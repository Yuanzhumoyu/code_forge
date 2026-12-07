//! 合法化**计划相**（v24 M1 立项，v25 M1 收口）：**只读地**算出"每条 ABI 边界上的聚合该怎么办"。
//!
//! ## 为什么要有这一相
//!
//! v23 的合法化是"每个 pass 就地改 IR 并立即重写使用处"，于是"谁先跑"成了隐式契约：
//! v23 收尾阶段由这套机制直接产出的缺陷有四个（use-before-def、`return` 跳出循环漏重写
//! 后续使用点、实参来源覆盖不全、pass 次序两向约束逼出 pass 拆分）。根因是**决策与改写
//! 缠在一起**：决策要读 IR、改写要写 IR，两者在同一遍里交替，谁先谁后就变成了语义。
//!
//! 本文件把**决策**单独摘出来：读 IR（落点一律问 [`Classifier`]），产出一份 [`AbiEdges`]
//! 计划，**一个字节的 IR 都不改**。物化（Phase B）拿到计划后**单遍**改写。
//!
//! ## 契约（v25 M1 起）
//!
//! - **只读**：`plan_abi_edges` 不调用任何 `make_inst` / `make_value` / `register_signature`
//!   / `tombstone_inst`；守卫 `plan_is_read_only` 用 IR 规模快照钉住这一点。
//! - **决策来源唯一**：落点一律问 `forge-abi`，且**只经** [`Classifier`]
//!   （`legalize/classify.rs`）——管线里**不出现**约定名分支，也不手抄落点枚举（通用性）。
//! - **完整前缀**：每个边界一次传入全部参数、返回与声明属性；登记聚合、宽值和栈实参边界，
//!   前面的标量、重复实参和隐藏结果指针都必须参与寄存器与栈空间分配。
//! - **载荷是规范类型**：计划里存的是 `forge-abi-model` 的 `ArgLoc` / `RetLoc`，不是本仓
//!   自己的一套"计划枚举"（v25 M1 删掉了那五种枚举——它们只在本文件内部构造与打印，
//!   是 `Placement` 的手抄投影）。
//! - **消费者按它改写**：`agg-param` / `agg-call` 只读计划、**不再自己问引擎**
//!   （它们的签名里已经拿不到机器与约定名，规则由类型系统保证）。
//! - **写一次**：[`Places`] 的每条键只允许写一次（第二次写是计划本身的 bug，
//!   守卫 `place_is_written_once` 钉住）。

use crate::IrError;
use crate::pipeline::legalize::classify::{AbiPlanCache, Classifier, scalar_stack_is_a_data_error};
use forge_abi::{ArgLoc, Placement, RetLoc};
use forge_ir::*;
use forge_isa_runtime::machine::target::TargetMachine;

/// 一个聚合或非原生宽标量形参的落点；`index` 是原始形参序号。
///
/// 为什么稀疏列表而不是"与形参一一对齐的 `Vec`"：对齐表要读者自己判"这一项是不是聚合"，
/// 而稀疏表连"索引"都显式写出来（`param_of(i)` 是 O(n) 的小查找，n = 聚合形参数）。
#[derive(Debug, Clone)]
pub(crate) struct ParamEdge {
    pub index: usize,
    pub loc: ArgLoc,
}

/// 一条需要物化的 call 实参：聚合、非原生宽标量或任意栈落点。
///
/// 使用原始参数序号作键：同一个 SSA 值可同时传到寄存器位置和栈位置，
/// 值相等不表示落点相等。sret 物化后查询方须先扣除新增的隐藏参数。
#[derive(Debug, Clone)]
pub(crate) struct CallArgEdge {
    pub inst: Inst,
    pub index: usize,
    pub val: Value,
    pub loc: ArgLoc,
}

/// 一条 call 结果（聚合或非原生宽标量）的落点。
#[derive(Debug, Clone)]
pub(crate) struct CallResultEdge {
    pub inst: Inst,
    pub val: Value,
    pub ret: RetLoc,
    pub parts: Vec<forge_abi::RegisterPart>,
}

/// **整个函数的 ABI 边界计划**（Phase A 的产物；Phase B 只读它）。
#[derive(Debug, Default, Clone)]
pub(crate) struct AbiEdges {
    pub entry_plan: Option<forge_abi::AbiPlan>,
    pub call_plans: forge_ir::entity::map::SecondaryMap<Inst, forge_abi::AbiPlan>,
    /// 这次计划问了引擎几次（入口一次，每个调用点一次）。
    pub plans: usize,
    /// 最终局部区平移，包含实际启用的帧顶变参保存区；入口对象地址相对真实 FP。
    pub shift: i32,
    /// 需要物化的形参落点（稀疏；按 `index` 查）。
    pub params: Vec<ParamEdge>,
    /// 需要物化的返回落点（`None` = 无需改写）。
    pub ret: Option<RetLoc>,
    pub ret_parts: Vec<Vec<forge_abi::RegisterPart>>,
    /// 各调用点需物化的实参落点（按 `(inst, 原始参数序号)` 查）。
    pub call_args: Vec<CallArgEdge>,
    /// 各调用点需物化的结果落点（按 `inst` 查）。
    pub call_results: Vec<CallResultEdge>,
}

impl AbiEdges {
    /// 原始形参 `index` 的落点（`None` = 不需要物化）。
    pub fn param_of(&self, index: usize) -> Option<&ArgLoc> {
        self.params
            .iter()
            .find(|e| e.index == index)
            .map(|e| &e.loc)
    }

    /// call `inst` 的结果落点。
    pub fn call_result_of(&self, inst: Inst) -> Option<&RetLoc> {
        self.call_results
            .iter()
            .find(|e| e.inst == inst)
            .map(|e| &e.ret)
    }

    /// 计划里一共有多少条"要动"的边界——诊断与"是否需要物化"判据用。
    pub fn actionable(&self) -> usize {
        self.params.len()
            + usize::from(self.ret.is_some())
            + self.call_args.len()
            + self.call_results.len()
    }

    /// 诊断用的一行摘要（`FORGE_TRACE_AGG`）：**逐条点名**要动的边界（哪条指令、哪个值、
    /// 落成什么）——调试"这条实参怎么传的"时，这一行比一串计数有用得多。
    pub fn summary(&self) -> String {
        let mut parts = vec![format!(
            "params={} ret={:?} call_args={} call_rets={} 引擎规划={}",
            self.params.len(),
            self.ret,
            self.call_args.len(),
            self.call_results.len(),
            self.plans
        )];
        for e in &self.params {
            parts.push(format!(
                "param#{} {} => {:?}",
                e.index, e.loc.what, e.loc.place
            ));
        }
        for e in &self.call_args {
            parts.push(format!("arg {:?} {:?} => {:?}", e.inst, e.val, e.loc.place));
        }
        for e in &self.call_results {
            parts.push(format!("ret {:?} {:?} => {:?}", e.inst, e.val, e.ret));
        }
        parts.join("；")
    }
}

/// **计划相主入口**：只读地算出 [`AbiEdges`]。
///
/// 输入：函数、机器视图、请求的 ABI 快照、已解析的约定名，以及用于解析直接变参调用
/// 固定前缀的模块签名表。计划中的参数序号始终属于改写前的签名。
///
/// **不登记 `va_arg`**：那一条的规则是**约定数据**（`VaInfo::arg_rules`），
/// `va` pass 本来就在手边（它自己 fail-closed 并点名缺哪条规则）——计划只描述
/// **物化相要改写的边界**，不做第三份"规则的转录"。
/// 输出：计划；**函数与它的类型表在整个过程中只被读**。
///
/// 落点决策一律来自 `forge-abi`，并只经 [`Classifier`]（`legalize/classify.rs`），
/// 需要"按值整块"还是"按引用"由**数据**说了算——这里没有任何约定名分支。
#[cfg(test)]
pub(crate) fn plan_abi_edges(
    func: &Function,
    machine: &impl TargetMachine,
    registry: &forge_abi::AbiRegistry,
    conv: &str,
    module_sigs: Option<&ModuleSigs>,
) -> Result<AbiEdges, IrError> {
    plan_abi_edges_cached(func, machine, registry, conv, module_sigs, None)
}

/// 与 [`plan_abi_edges`] 相同，但可复用请求级整签名计划缓存（机器/注册表/
/// 指针视图由调用方保证一致）。
pub(crate) fn plan_abi_edges_cached(
    func: &Function,
    machine: &impl TargetMachine,
    registry: &forge_abi::AbiRegistry,
    conv: &str,
    module_sigs: Option<&ModuleSigs>,
    plan_cache: Option<&AbiPlanCache>,
) -> Result<AbiEdges, IrError> {
    // 读路径纪律：入口取一次读锁，内部把 `&TypeStore` 传下去（不再逐次 borrow）。
    let types = func.types.clone();
    let store = types.borrow();
    // 宽整数门槛属于整数运算能力；32 位机器上的 i64 同样需要物化。
    // 浮点是否需要边界转换由 ABI 片段/落点决定，不能因 GPR 窄就把 f64
    // 当作宽整数拆开。所有聚合和向量都登记，不以宿主 usize 或指针宽度决定。
    let native_bytes = crate::pipeline::integer_caps::IntegerCaps::for_machine(machine)?
        .limb_bits()
        .div_ceil(8);
    let needs_boundary = |ty| {
        store.is_aggregate(ty)
            || store.is_vector(ty)
            || (store.is_int(ty) && store.size_bytes(ty) > native_bytes)
    };
    let pointer = forge_abi::TyView::from_ir_type(&store, TypeId::PTR);
    let mut clf = Classifier::new(machine, registry, conv, pointer).with_cache(plan_cache);
    let entry = clf.plan(&crate::pipeline::sig_view::signature_view_with_store(
        func, &store,
    )?)?;
    // 栈地址平移属于当前函数的帧；不能借用任意调用点计划的保存集推导。
    let mut edges = AbiEdges {
        shift: crate::pipeline::frame_layout::frame_layout_info(machine, Some(&entry))?
            .stack_slot_shift,
        ..Default::default()
    };

    // ── 形参 ──────────────────────────────────────────────────────
    // **按大小登记，不只认聚合**（v27 M6-83，`WA-52`）：128 位整数是 16 字节**标量**，
    // 它的落点同样可能要求"按引用 / 向量槽"，不能因为"不是聚合"就不登记——
    // 那样 ABI 层与物化层都看不到这条边界，最后只能在发射侧炸成 `MOV_RM8_R64`。
    let signature = store.get_signature(func.signature);
    for (i, (t, _)) in signature.params.iter().enumerate() {
        let byval = func.param_attrs.get(i).and_then(|a| a.byval);
        let loc = entry
            .args
            .get(i)
            .ok_or_else(|| IrError::Internal(format!("入口计划缺少参数 {i}")))?;
        let on_stack = matches!(
            loc.place,
            Placement::Stack { .. } | Placement::StackByVal { .. }
        );
        // 栈参数一律从原始位置按类型装载，不能留给序言按机器字长搬运。
        if byval.is_none()
            && !needs_boundary(*t)
            && loc.parts.is_empty()
            && !on_stack
            && !matches!(loc.place, Placement::Indirect { .. })
        {
            continue;
        }
        if store.is_vector(*t) && !matches!(loc.place, Placement::Indirect { .. }) && !on_stack {
            continue;
        }
        if let Placement::Stack { size, .. } = loc.place
            && store.is_aggregate(*t)
            && byval.is_none()
        {
            // 标量语义的 `Stack` 对聚合不该出现；出现了就是约定数据有问题。
            return Err(scalar_stack_is_a_data_error(conv, size));
        }
        edges.params.push(ParamEdge {
            index: i,
            loc: loc.clone(),
        });
    }

    // ── 返回 ──────────────────────────────────────────────────────
    if signature.returns.iter().copied().enumerate().any(|(i, t)| {
        (needs_boundary(t)
            || entry.ret_parts.get(i).is_some_and(|p| !p.is_empty())
            || matches!(entry.ret, RetLoc::Indirect { .. }))
            && (!store.is_vector(t) || matches!(entry.ret, RetLoc::Indirect { .. }))
    }) {
        edges.ret = Some(entry.ret.clone());
        edges.ret_parts = entry.ret_parts.clone();
    }
    edges.entry_plan = Some(entry);

    // ── call 实参 / 结果、`va_arg` ────────────────────────────────────
    for (_, bd) in func.dfg.blocks() {
        for &ii in &bd.inst_order {
            let inst = func.dfg.inst_data(ii);
            match inst.opcode {
                Opcode::Call | Opcode::CallIndirect => {
                    let skip = usize::from(inst.opcode == Opcode::CallIndirect);
                    // 标量也可能耗尽寄存器。所有调用先规划，栈实参统一物化为
                    // 有类型的 IR Store；不能由 isel 再选一条固定宽度的 ABI store。
                    let signature = crate::pipeline::sig_view::call_signature_view(
                        func,
                        &store,
                        ii,
                        module_sigs,
                    )?;
                    let call_conv = inst
                        .call
                        .as_ref()
                        .and_then(|call| call.convention.as_ref())
                        .map(|id| crate::pipeline::conv_registry::resolve(registry, id))
                        .transpose()?;
                    let call =
                        clf.plan_with_conv(&signature, call_conv.as_deref().unwrap_or(conv))?;
                    // 固定帧只能维持入口承诺的栈对齐；提高减栈字节数不能修复入口地址余数。
                    // 更强的被调对齐需动态重对齐能力，不能按约定名字猜测可执行性。
                    if call.stack.align == 0 {
                        return Err(IrError::Internal("调用计划的栈对齐不能为零".into()));
                    }
                    if !edges
                        .entry_plan
                        .as_ref()
                        .expect("entry plan")
                        .stack
                        .align
                        .is_multiple_of(call.stack.align)
                    {
                        return Err(IrError::capability(
                            "ABI_CALL_REALIGNMENT",
                            "callee stack alignment requires dynamic realignment",
                        ));
                    }
                    // 当前发射器没有调用后的 SP 恢复协议，不能忽略被调方弹栈事实。
                    if call.callee_pop_bytes != 0 {
                        return Err(IrError::capability(
                            "ABI_CALLEE_POP_CALL",
                            "callee-pop call requires stack restoration",
                        ));
                    }
                    for (index, &v) in inst.operands.iter().skip(skip).enumerate() {
                        let Some(ty) = func.dfg.value_type(v) else {
                            continue;
                        };
                        let loc = call.args.get(index).ok_or_else(|| {
                            IrError::Internal(format!("调用计划 {ii:?} 缺少参数 {index}"))
                        })?;
                        let on_stack = matches!(
                            loc.place,
                            Placement::Stack { .. } | Placement::StackByVal { .. }
                        );
                        let byval = inst.param_attrs.get(index).and_then(|a| a.byval);
                        if byval.is_none()
                            && !needs_boundary(ty)
                            && loc.parts.is_empty()
                            && !on_stack
                            && !matches!(loc.place, Placement::Indirect { .. })
                        {
                            continue;
                        }
                        if store.is_vector(ty)
                            && !matches!(loc.place, Placement::Indirect { .. })
                            && !on_stack
                        {
                            continue;
                        }
                        if let Placement::Stack { size, .. } = loc.place
                            && store.is_aggregate(ty)
                            && byval.is_none()
                        {
                            return Err(scalar_stack_is_a_data_error(conv, size));
                        }
                        edges.call_args.push(CallArgEdge {
                            inst: ii,
                            index,
                            val: v,
                            loc: loc.clone(),
                        });
                    }
                    // 每个语言结果独立登记，不能只处理第一个结果并清掉其余结果。
                    for (index, &value) in inst.results.iter().enumerate() {
                        let Some(rt) = func.dfg.value_type(value) else {
                            continue;
                        };
                        if !needs_boundary(rt)
                            && call.ret_parts.get(index).is_none_or(|p| p.is_empty())
                            && !matches!(call.ret, RetLoc::Indirect { .. })
                        {
                            continue;
                        }
                        let ret = if inst.results.len() == 1 {
                            call.ret.clone()
                        } else {
                            RetLoc::Reg {
                                reg: call
                                    .ret
                                    .reg_refs()
                                    .nth(index)
                                    .ok_or_else(|| {
                                        IrError::Internal("多值返回缺少对应寄存器".into())
                                    })?
                                    .clone(),
                            }
                        };
                        if store.is_vector(rt) && !matches!(ret, RetLoc::Indirect { .. }) {
                            continue;
                        }
                        if !matches!(ret, RetLoc::Indirect { .. })
                            && call.ret_parts.get(index).is_none_or(|p| p.is_empty())
                            && store.size_bytes(rt) > 16
                        {
                            return Err(crate::IrError::capability(
                                "AGG_RET_PLACEMENT",
                                format!(
                                    "聚合返回 {} 字节：这份约定既不是 sret 也不是寄存器档：type {rt:?}",
                                    store.size_bytes(rt)
                                ),
                            ));
                        }
                        edges.call_results.push(CallResultEdge {
                            inst: ii,
                            val: value,
                            ret,
                            parts: call.ret_parts.get(index).cloned().unwrap_or_default(),
                        });
                    }
                    edges.call_plans.insert(ii, call);
                }
                _ => {}
            }
        }
    }

    edges.plans = clf.plans();
    Ok(edges)
}

#[cfg(test)]
mod tests;
