//! 聚合 ABI 展开(Stage 0.5)——从 compiler.rs 分批迁出(第四十一轮)。
//!
//! 聚合参数、返回、存储及 call 结果的 IR 层展开。
//!
//! - 对象字节由目标布局决定；ABI 边界按计划选择寄存器段、按引用或栈副本。
//! - **触发判据只有一处**（[`needs_agg_expand`]）：保守的"提没提到聚合"，只用于决定
//!   要不要克隆 IR——`v23 M3` 之前这里是 7 个各扫一种模式的 `has_*`，
//!   漏一个就**静默少跑一个 pass**（历史事故：`has_large_agg_ret` 曾缺失 ⇒ 大聚合返回
//!   的纯 call+extractvalue 函数展开不到 ⇒ 5 vs 6 错值）。
//! - 每个 pass **自报改动了什么**（[`ChangeSet`]），不再靠预判"可能要有改动"。
//!
//! 依赖约定:仅依赖 forge_ir 与 crate::pipeline::agg_const;
//! 不依赖 CompileState(展开在 CompileState::new 之前执行——常量池克隆时序)。

use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

/// 一次聚合展开**改动了什么**（v23 M3：由展开驱动自报，取代 7 个 `has_*` 预判）。
///
/// 口径 = **IR 的变化量**（新指令/新值/新常量）加"sret 形参是否立起来"。
/// 为什么用变化量而不是让 8 个 pass 各自返回计数：变化量是**完整**的（新增的 pass
/// 自动被覆盖，不会像 `has_*` 那样"新加一类模式却忘了加判据"），而且它就是我们要
/// 断言的那件事——"含聚合的函数必须真的改了东西"。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChangeSet {
    /// 新增指令数（墓碑化/改写不计，只有真的插入了新指令才算）。
    pub new_insts: usize,
    /// 新增值数。
    pub new_values: usize,
    /// 新增常量数（常量池是展开的产物之一：打包出的 i64 段值）。
    pub new_consts: usize,
    /// 是否立起了 sret 形参（`expand_sret_return` 的产物）。
    pub sret: bool,
}

impl ChangeSet {
    /// 改动总数（含 sret 的那 1 次）。
    pub fn total(&self) -> usize {
        self.new_insts + self.new_values + self.new_consts + usize::from(self.sret)
    }

    /// 并入另一批的变化量（v23 收尾 M7）：入口把合法化拆成"聚合族 + va"两批跑
    /// （ABI 槽必须在聚合族**之后**排布），所以账要合起来报。
    pub fn merge(&mut self, other: Self) {
        self.new_insts += other.new_insts;
        self.new_values += other.new_values;
        self.new_consts += other.new_consts;
        self.sret |= other.sret;
    }
}

/// IR 的规模快照（`ChangeSet` 的差分量）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct IrSize {
    pub insts: usize,
    pub values: usize,
    pub consts: usize,
}

impl IrSize {
    /// 取当前规模。
    pub fn of(func: &Function) -> Self {
        Self {
            insts: func.dfg.insts().count(),
            values: func.dfg.values().count(),
            consts: func.constants.len(),
        }
    }

    /// 与 `before` 的差 + sret 标记 → [`ChangeSet`]。
    pub fn delta_to(self, before: Self, sret: bool) -> ChangeSet {
        ChangeSet {
            new_insts: self.insts.saturating_sub(before.insts),
            new_values: self.values.saturating_sub(before.values),
            new_consts: self.consts.saturating_sub(before.consts),
            sret,
        }
    }
}

/// **是否需要可变副本**（Stage 0.5 展开的克隆判据）——**唯一**的预判。
///
/// 判据 = 含 GEP **或** 提到过任何聚合类型/聚合字面量。**保守**（宁可多克隆一次，
/// 不可漏判）：漏判的后果不是慢，而是**该展开的没展开**（静默错值）；多判的后果
/// 只是克隆一份 `Function`。
///
/// `v23 M3` 之前这里是 7 个各扫一种模式的 `has_*`（`has_large_agg_ret` 等），
/// 每个都可能漏——历史事故就是这么来的。现在只有这一处，且它是**过近似**的。
pub(crate) fn needs_agg_expand(func: &Function) -> bool {
    has_gep(func) || mentions_aggregate(func)
}

/// 函数是否含 GEP（GEP 的源元素类型不在 IR 值类型里，必须单独扫）。
fn has_gep(func: &Function) -> bool {
    for (_, bd) in func.dfg.blocks() {
        for ii in bd.inst_order.iter().copied().chain(bd.terminator_opt()) {
            if func.dfg.inst_data(ii).opcode == Opcode::GetElementPtr {
                return true;
            }
        }
    }
    false
}

/// 函数**提到过**聚合吗（形参/返回/指令操作数与结果类型，或聚合字面量）。
///
/// 过近似：任何一处聚合类型出现即真——包括"其实不需要展开"的情形（如纯 `insertvalue`
/// 链）。代价只是一次克隆。
fn mentions_aggregate(func: &Function) -> bool {
    // byval 的对象类型藏在属性里；SSA 值仍是 ptr，也必须进入 ABI 物化。
    if func.param_attrs.iter().any(|a| a.byval.is_some()) {
        return true;
    }
    let ts = func.types.borrow();
    // 已持有类型快照，签名也从同一份读取，避免 param_types/return_types 重复取锁。
    let sig = ts.get_signature(func.signature);
    if sig
        .params
        .iter()
        .map(|p| &p.0)
        .chain(sig.returns.iter())
        .any(|t| ts.is_aggregate(*t))
    {
        return true;
    }
    for (_, bd) in func.dfg.blocks() {
        if bd.param_values.iter().any(|v| {
            func.dfg
                .value_type(*v)
                .is_some_and(|ty| ts.is_aggregate(ty))
        }) {
            return true;
        }
        for ii in bd.inst_order.iter().copied().chain(bd.terminator_opt()) {
            let inst = func.dfg.inst_data(ii);
            if inst.param_attrs.iter().any(|a| a.byval.is_some()) {
                return true;
            }
            let tys = inst
                .results
                .iter()
                .chain(inst.operands.iter())
                .filter_map(|v| func.dfg.value_type(*v));
            for ty in tys {
                if ts.is_aggregate(ty) {
                    return true;
                }
            }
            if inst
                .operands
                .iter()
                .any(|v| matches!(func.dfg.value_data(*v).def, ValueDef::AggConst(_)))
            {
                return true;
            }
        }
    }
    false
}

/// **一个聚合值在 IR 层的位置**（v24 M1：唯一表示）。
///
/// 与旧的 `Places` 的区别：① 显式表达"注意：段值"这半边（旧表只记内存那半边，
/// 段值靠调用点另传一个 `segs: &[Value]` ⇒ 同一个值的表示**散在两个参数里**）；
/// ② 语义更窄——`Mem` 只表示"值住在这些字节里"，不再兼职"槽类型"（类型从值的 IR 类型取）。
#[derive(Debug, Clone)]
pub(crate) enum Place {
    /// 内存：住在某个 `Ptr` 值指向的字节里（帧槽 / 调用方副本 / `[fp + offset]`）。
    Mem(Value),
}

/// **位置表**：键 `Value` → [`Place`]，**每条键只允许写一次**。
///
/// 写一次是硬约束而不是约定：旧的 `Places` 由多个 pass 陆续写入、后写覆盖先写，
/// 于是"谁先跑"变成了语义（v23 的 pass 次序脆弱性根因）。第二次写必然意味着
/// 计划或物化有 bug，因此 debug 构建直接 panic。
#[derive(Debug, Default)]
pub(crate) struct Places {
    map: SecondaryMap<Value, Place>,
}

impl Places {
    /// 登记一个值的位置。**同一值第二次登记 = bug**（debug 下 panic）。
    pub fn set(&mut self, v: Value, p: Place) {
        debug_assert!(
            self.map.get(v).is_none(),
            "位置表：值 {v:?} 被登记了两次（先 {:?}）——同一值只能有一个位置",
            self.map.get(v)
        );
        self.map.insert(v, p);
    }

    /// 查询（`None` = 这个值没有"内存位置"，按普通标量/段值处理）。
    pub fn get(&self, v: Value) -> Option<&Place> {
        self.map.get(v)
    }

    /// 值**是否已登记位置**（任何种类）。
    pub fn contains(&self, v: Value) -> bool {
        self.map.get(v).is_some()
    }

    /// 值的**内存地址**（只有 [`Place::Mem`] 有）；`None` = 不在内存里（段值 / 未登记）。
    ///
    /// 这是旧代码里 `agg_slots.get(v).map(|&(a, _)| a)` 的**唯一替代**——把"取地址"这件事
    /// 收成一个访问器，免得各处再各写一遍模式匹配。
    pub fn addr(&self, v: Value) -> Option<Value> {
        self.map.get(v).map(|Place::Mem(a)| *a)
    }
}

#[cfg(test)]
mod tests {
    use forge_ir::ir::builder::FunctionBuilder;
    use forge_ir::ir::types::{FunctionSignature, TypeField};
    use forge_ir::{TypeContext, TypeId};

    /// **C2 回归判据**（v23 M3）：克隆判据必须**保守**——只要函数里出现过聚合，
    /// 就必须说"要展开"（宁可多克隆一次，不可漏跑一个 pass）。
    ///
    /// 背景：这里是 7 个各扫一种模式的 `has_*`（`has_large_agg_ret` 等），
    /// 漏一个模式 ⇒ 那个 pass 静默不跑（历史事故：大聚合返回的纯 call+extractvalue
    /// 函数展开不到 ⇒ 5 vs 6 错值）。
    #[test]
    fn needs_agg_expand_is_conservative() {
        // ① 聚合形参（>8B）⇒ 真。
        let ctx = TypeContext::new();
        let agg = ctx.borrow_mut().struct_named(
            "Agg2",
            vec![TypeField::new(TypeId::I64), TypeField::new(TypeId::I64)],
            false,
        );
        let sig = FunctionSignature::new(&[(agg, "a")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("agg_param", ctx, sig);
        let (e, params) = b.create_block_with_params(&[(agg, "a")]);
        b.switch_to_block(e);
        let one = b.const_int(1, TypeId::I64);
        let _ = params;
        b.ret(&[one]);
        let f = b.finish().expect("agg_param");
        assert!(
            super::needs_agg_expand(&f),
            "聚合形参必须触发展开（宁多克隆，不可漏跑）"
        );

        // ② 只有标量的函数 ⇒ 假（不白克隆）。
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("scalar", ctx, sig);
        let (e, params) = b.create_block_with_params(&[(TypeId::I64, "x")]);
        b.switch_to_block(e);
        let one = b.const_int(1, TypeId::I64);
        let sum = b.iadd(params[0], one);
        b.ret(&[sum]);
        let f = b.finish().expect("scalar");
        assert!(
            !super::needs_agg_expand(&f),
            "纯标量函数不该触发聚合展开（否则每个函数都白克隆一份 IR）"
        );
    }

    /// `ChangeSet` 的差分量：只算**新增**，减少（墓碑化/删除）不计为改动。
    #[test]
    fn change_set_counts_only_growth() {
        let before = super::IrSize {
            insts: 10,
            values: 20,
            consts: 3,
        };
        let after = super::IrSize {
            insts: 14,
            values: 20,
            consts: 5,
        };
        let cs = after.delta_to(before, true);
        assert_eq!((cs.new_insts, cs.new_values, cs.new_consts), (4, 0, 2));
        assert!(cs.sret);
        assert_eq!(cs.total(), 7, "总数 = 3 项增量 + sret 的 1");
    }

    /// **`va_arg` 产生的聚合必须让"要不要合法化"为真**（v23 收尾 M7 实测抓到）：
    /// 真执行用例（`test_jit_va_arg_reads_unnamed_aggregate_arg`）里，`va_arg(聚合)` +
    /// 后续 `extractvalue` 的函数**没被合法化** ⇒ `ExtractValue` 掉到 lowering ⇒
    /// `Unsupported("DSL lowering")`。根因就在这个判据上。
    #[test]
    fn va_arg_of_aggregate_needs_agg_expand() {
        use forge_ir::ir::builder::FunctionBuilder;
        use forge_ir::ir::types::{FunctionSignature, TypeContext};
        use forge_ir::{Opcode, TypeId};

        let ctx = TypeContext::new();
        let agg = ctx
            .borrow_mut()
            .struct_anon(vec![TypeId::I64, TypeId::I64], false);
        let sig =
            FunctionSignature::new(&[(TypeId::I64, "fmt")], &[TypeId::I64]).with_variadic(true);
        let mut b = FunctionBuilder::new("callee", ctx, sig);
        let (e, _p) = b.create_block_with_params(&[(TypeId::I64, "fmt")]);
        b.switch_to_block(e);
        let va = b.va_start();
        let a = b.va_arg(va, agg);
        let f0 = b.extract_value(a, 0);
        b.ret(&[f0]);
        let f = b.finish().expect("build");
        assert!(
            super::needs_agg_expand(&f),
            "`va_arg` 的结果是聚合 ⇒ 必须判为\"要合法化\"（否则 ExtractValue 落到 lowering）"
        );
        assert!(
            f.dfg.insts().any(|(_, d)| d.opcode == Opcode::VaArg),
            "夹具里应有 VaArg"
        );
    }
}
