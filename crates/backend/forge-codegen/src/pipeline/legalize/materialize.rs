//! 合法化**物化相**（v24 M1 Phase B）：**按指令序单遍**改写，取代散在多个 pass 里的
//! 旧的就地改写函数与"生成后搬运"那套写法。
//!
//! ## 为什么要单遍 + 自己构造块内指令序
//!
//! 旧机制的形状是"生成指令（`make_inst` 追加到**块尾**）→ 再把它们搬到使用点之前"
//! （6 个调用点各搬一次）。v23 收尾的真凶就是这么来的：by-ref 分支漏搬一次
//! ⇒ 生成的 `Load` 排在自己消费者（`Copy`）**之后** ⇒ **use before def** ⇒ 分配器读到陈旧
//! 寄存器（症状：字段各自读对、一起用就错、每次运行值都不同）。
//!
//! 本相把这件事变成**构造式**：逐块读出指令序快照，为每条指令算出要插入的生成指令，
//! 拼成新的 `inst_order` **一次写回**。生成指令**天生排在它的消费者之前**——
//! 不需要"搬"，也就没有"漏搬"。
//!
//! 生成指令的**捕获方式**：`make_inst` 一律追加到块尾，所以比较处理前后块序的长度即可捕获
//! "这条指令生成的"那些，所有使用点只读取统一的对象地址。
//!
//! 本相处理位置表中的 `extractvalue`、`store`、`insertvalue`，并衔接已规划的
//! call/ret 载体。输入 load 的外部读取在入口快照化，此处只读取值的对象表示。
//!
//! 判据见文件末尾两条守卫：生成指令**先于**其消费者、以及本相**幂等**。

use crate::IrError;
use crate::pipeline::agg_expand::{ChangeSet, IrSize, Place, Places};
use forge_ir::*;

/// **物化相主入口**：把 `Places` 里登记过的聚合值，其 `extractvalue` / `store` 使用
/// 单遍展开成显式 IR。
///
/// 返回本相改动的规模（`ChangeSet`）；同一函数跑第二遍应为零（幂等）。
pub(crate) fn materialize_memory_uses(
    func: &mut Function,
    places: &mut Places,
) -> Result<ChangeSet, IrError> {
    let before = IrSize::of(func);
    // 只处理下面三类对象使用；ABI 收尾会重复调用，无候选时不取快照。
    if !func.dfg.insts().any(|(_, inst)| {
        matches!(
            inst.opcode,
            Opcode::ExtractValue | Opcode::Store | Opcode::InsertValue
        )
    }) {
        return Ok(ChangeSet::default());
    }
    // 读路径纪律：整个 pass 只取**一次**读锁（`types` 是 Arc 克隆，不与 `func` 的可变借用冲突）。
    let types = func.types.clone();
    let store = types.borrow();
    let blocks: Vec<Block> = func.dfg.blocks().map(|(b, _)| b).collect();
    for b in blocks {
        let order: Vec<Inst> = func.dfg.block(b).inst_order.clone();
        let mut new_order: Vec<Inst> = Vec::with_capacity(order.len());
        for ii in order {
            let tail_before = func.dfg.block(b).inst_order.len();
            handle_inst(func, &store, places, b, ii)?;
            let after = func.dfg.block(b).inst_order.clone();
            // **生成指令天生排在消费者之前**（构造式，而不是"事后搬"）。
            new_order.extend_from_slice(&after[tail_before..]);
            new_order.push(ii);
        }
        func.dfg.block_mut(b).inst_order = new_order;
    }
    Ok(IrSize::of(func).delta_to(before, false))
}

/// 单条指令按其语义消费已登记的对象表示。
fn handle_inst(
    func: &mut Function,
    store: &forge_isa_runtime::ir::ir::types::TypeStore,
    places: &mut Places,
    block: Block,
    ii: Inst,
) -> Result<(), IrError> {
    match func.dfg.inst_data(ii).opcode {
        Opcode::ExtractValue => expand_extract(func, store, places, block, ii),
        Opcode::Store => expand_store(func, store, places, block, ii),
        Opcode::InsertValue => memoryize_insertvalue(func, store, places, block, ii),
        _ => Ok(()),
    }
}

/// **沿定义链求一个聚合值的内存地址**（v24 M3 的共享助手）：拿到地址 ⇒ 它的字节就在那儿。
///
/// 按已有表示或定义处理：
///
/// * `places` 里已有地址（形参 / call 结果 / 已物化过的链）⇒ 直接返回；
/// * 定义是 `insertvalue` ⇒ **先物化它**（递归，因为它的基值也可能是链），再取地址；
/// * `load` 指向已捕获的快照，聚合常量可以写入新槽；
/// * 尚未有地址表示的值 ⇒ `None`；调用方仅能为 `undef` / `poison` 选择任意字节。
///
/// 为什么要"沿链"而不是只看一步：`%t1 = insertvalue undef, 4, 0` → `%t2 = insertvalue %t1, 7, 1`
/// 这种构造里，**`%t2` 的基值 `%t1` 自己就是链**。只看一步会拿到 `None`、把 `%t1` 的字段
/// 按 0 处理——那是**静默错值**（v23 的教训），所以这里必须递归。
pub(crate) fn ensure_value_addr(
    func: &mut Function,
    store: &forge_isa_runtime::ir::ir::types::TypeStore,
    places: &mut Places,
    block: Block,
    v: Value,
) -> Result<Option<Value>, IrError> {
    if let Some(a) = places.addr(v) {
        return Ok(Some(a));
    }
    if let ValueDef::AggConst(cid) = func.dfg.value_data(v).def {
        let agg = func
            .constants
            .agg(cid)
            .ok_or_else(|| IrError::Internal("aggregate constant missing".into()))?;
        let bytes = crate::pipeline::agg_const::pack_agg_bytes(func, agg)?;
        let align = store.alignment(func.dfg.value_type(v).unwrap());
        let (_, slot) = super::common::place_addr_of_slot(func, block, bytes.len(), align);
        super::object_memory::write_bytes(func, block, slot, &bytes, None);
        // 按使用点生成的地址不登记为全局表示，避免另一分支引用不支配它的槽。
        return Ok(Some(slot));
    }
    let ValueDef::Inst(def, _) = func.dfg.value_data(v).def else {
        return Ok(None);
    };
    match func.dfg.inst_data(def).opcode {
        Opcode::Load => Ok(func.dfg.inst_data(def).operands.first().copied()),
        Opcode::InsertValue => {
            memoryize_insertvalue(func, store, places, block, def)?;
            Ok(places.addr(v))
        }
        _ => Ok(None),
    }
}

/// 展开 `%r = insertvalue <聚合> %agg, %x, i`：把**来源聚合的字节**搬进一个**自己的**帧槽
/// （不能就地改来源——来源可能住在调用方内存里，改它就是改调用方的数据），再把插入的字段写进
/// 槽内对应偏移；结果值登记成"住在该槽"。后续使用由本相在这条指令**之后**自然处理，无需递归。
///
/// **v24 M3：公开为共享助手**——调用实参 pass 也要用同一条路径（`insertvalue` 链搭出来的聚合
/// 作为实参时，它需要先拿到槽地址才能逐段 load）。两处共用一份实现，才不会出现
/// "这边支持了、那边还 fail-closed"的分叉。
pub(crate) fn memoryize_insertvalue(
    func: &mut Function,
    store: &forge_isa_runtime::ir::ir::types::TypeStore,
    places: &mut Places,
    block: Block,
    ii: Inst,
) -> Result<(), IrError> {
    let (agg_v, elem, res, idx) = {
        let inst = func.dfg.inst_data(ii);
        let (Some(&agg_v), Some(&elem), Some(&res)) = (
            inst.operands.first(),
            inst.operands.get(1),
            inst.results.first(),
        ) else {
            return Ok(());
        };
        let Some(Immediate::Uint(idx)) = inst.immediates.first() else {
            return Err(IrError::Internal("insertvalue 缺字段索引 immediate".into()));
        };
        (agg_v, elem, res, *idx as u32)
    };
    let Some(agg_ty) = agg_ty_of(func, store, agg_v) else {
        return Ok(());
    };
    let size = store.size_bytes(agg_ty) as usize;
    let foff = store
        .field_offset(agg_ty, idx)
        .ok_or_else(|| IrError::Internal(format!("insertvalue 字段越界：{idx}")))?;
    let fty = store
        .aggregate_elem_type(agg_ty, idx)
        .ok_or_else(|| IrError::Internal(format!("insertvalue 字段类型缺失：{idx}")))?;
    let src = ensure_value_addr(func, store, places, block, agg_v)?;
    let (_, slot) = super::common::place_addr_of_slot(func, block, size, store.alignment(agg_ty));
    if let Some(src) = src {
        super::object_memory::copy(func, block, src, slot, size, None, None);
    } else if matches!(func.dfg.value_data(agg_v).def, ValueDef::Inst(id, _)
        if matches!(func.dfg.inst_data(id).opcode, Opcode::Undef | Opcode::Poison))
    {
        super::object_memory::write_bytes(func, block, slot, &vec![0; size], None);
    } else {
        return Err(super::object_memory::missing_representation(
            "insertvalue 基值缺少对象表示",
        ));
    }
    let field_addr = field_addr_of(func, block, slot, foff)?;
    if store.is_aggregate(fty) {
        let src = ensure_value_addr(func, store, places, block, elem)?
            .ok_or_else(|| IrError::Internal("aggregate field has no representation".into()))?;
        super::object_memory::copy(
            func,
            block,
            src,
            field_addr,
            store.size_bytes(fty) as usize,
            None,
            None,
        );
    } else {
        super::object_memory::store_scalar(func, block, field_addr, elem);
    }
    // 3) 结果值登记成"住在该槽"，原指令墓碑化。
    if !places.contains(res) {
        places.set(res, Place::Mem(slot));
    }
    func.tombstone_inst(ii);
    Ok(())
}

/// 展开一条 `%r = extractvalue <聚合> %agg, idx`，其中 `%agg` 在 `Places` 里有位置。
///
/// - **内存档**（`Mem(addr)`）：字段就在 `addr + foff`。标量字段按精确字节恢复，原指令改
///   `Copy`；嵌套聚合字段 ⇒ **直接登记子地址**并墓碑化（**不拷贝**——旧实现在这里会新开一个槽
///   再把字节搬一遍，纯冗余）。
fn expand_extract(
    func: &mut Function,
    store: &forge_isa_runtime::ir::ir::types::TypeStore,
    places: &mut Places,
    block: Block,
    ii: Inst,
) -> Result<(), IrError> {
    // 先把要用的字段**拷出来**（避免与随后的 `make_inst`（可变借用）冲突）。
    let (agg_v, res, idx) = {
        let inst = func.dfg.inst_data(ii);
        let Some(&agg_v) = inst.operands.first() else {
            return Ok(());
        };
        let Some(&res) = inst.results.first() else {
            return Ok(());
        };
        let Some(Immediate::Uint(idx)) = inst.immediates.first() else {
            return Err(IrError::Internal("extractvalue 索引缺失".into()));
        };
        (agg_v, res, *idx as u32)
    };
    let Some(place) = places.get(agg_v).cloned() else {
        return Ok(());
    };
    // ABI 参数可以改成指针或寄存器片段，但对象值仍保留原始聚合类型。
    // 字段布局只从该类型读取，不能从载体宽度或指针类型反推。
    let Some(agg_ty) = agg_ty_of(func, store, agg_v) else {
        return Ok(());
    };
    let foff = store
        .field_offset(agg_ty, idx)
        .ok_or_else(|| IrError::Internal(format!("extractvalue 字段偏移缺失：{idx}")))?;
    let fty = store
        .aggregate_elem_type(agg_ty, idx)
        .ok_or_else(|| IrError::Internal(format!("extractvalue 字段类型缺失：{idx}")))?;

    match place {
        Place::Mem(addr) => {
            let field_addr = field_addr_of(func, block, addr, foff)?;
            if store.is_aggregate(fty) {
                // 嵌套聚合：**登记子地址**即可（字段所在的那段字节就在父内存里）。
                if !places.contains(res) {
                    places.set(res, Place::Mem(field_addr));
                }
                func.tombstone_inst(ii);
                return Ok(());
            }
            let lv = super::object_memory::load_scalar(func, block, field_addr, fty);
            rewrite_to_copy(func, ii, lv);
            Ok(())
        }
    }
}

/// 将聚合快照写到目标，仅目标侧继承原 store 的可观察性。
fn expand_store(
    func: &mut Function,
    store: &TypeStore,
    places: &Places,
    block: Block,
    ii: Inst,
) -> Result<(), IrError> {
    let original = func.dfg.inst_data(ii).clone();
    let (Some(&value), Some(&dst)) = (original.operands.first(), original.operands.get(1)) else {
        return Ok(());
    };
    let Some(place) = places.get(value) else {
        return Ok(());
    };
    let ty = agg_ty_of(func, store, value)
        .ok_or_else(|| IrError::Internal("aggregate object type missing".into()))?;
    let size = store.size_bytes(ty) as usize;
    match place {
        Place::Mem(src) => {
            super::object_memory::copy(func, block, *src, dst, size, None, Some(&original))
        }
    }
    func.tombstone_inst(ii);
    Ok(())
}

/// 对象类型始终来自原始聚合值；ABI 载体和对象地址不替换它的类型身份。
fn agg_ty_of(
    func: &Function,
    store: &forge_isa_runtime::ir::ir::types::TypeStore,
    v: Value,
) -> Option<TypeId> {
    func.dfg.value_type(v).filter(|t| store.is_aggregate(*t))
}

/// 字段地址 = `addr + foff`（`foff == 0` 时就是 `addr`，省掉一条常量与一条加法）。
fn field_addr_of(
    func: &mut Function,
    block: Block,
    addr: Value,
    foff: u32,
) -> Result<Value, IrError> {
    if foff == 0 {
        return Ok(addr);
    }
    Ok(add_const(func, block, addr, foff))
}

/// 地址偏移取目标指针宽度，不依赖 ABI 整数段。
fn add_const(func: &mut Function, block: Block, addr: Value, k: u32) -> Value {
    super::object_memory::offset(func, block, addr, k as usize)
}

/// 把一条指令就地改成 `Copy <v>`（值由生成指令承载，原指令保留以便其使用者不必改）。
fn rewrite_to_copy(func: &mut Function, ii: Inst, v: Value) {
    {
        let inst = func.dfg.inst_mut(ii);
        inst.opcode = Opcode::Copy;
        inst.operands = smallvec::smallvec![v];
        inst.immediates = smallvec::smallvec![];
    }
    func.refresh_inst_uses(ii);
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::ir::builder::FunctionBuilder;
    use forge_ir::ir::types::{FunctionSignature, TypeContext};

    /// 夹具：`f({i64,i64} %s) -> i64`，体内 `extractvalue %s,0` 与 `extractvalue %s,1` 相加。
    ///
    /// 与 v23 收尾那条真执行用例同形（它当初就是因为"两个字段一起用"才暴露 use-before-def）。
    fn fixture() -> (Function, Value, Value) {
        let ctx = TypeContext::new();
        let agg = ctx
            .borrow_mut()
            .struct_anon(vec![TypeId::I64, TypeId::I64], false);
        let sig = FunctionSignature::new(&[(agg, "s")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("mem_extract", ctx, sig);
        let (e, ps) = b.create_block_with_params(&[(agg, "s")]);
        b.switch_to_block(e);
        let slot = b.stack_addr(-32);
        let e0 = b.extract_value(ps[0], 0);
        let e1 = b.extract_value(ps[0], 1);
        let r = b.iadd(e0, e1);
        b.ret(&[r]);
        let f = b.finish().expect("build");
        (f, ps[0], slot)
    }

    /// **生成指令必须先于它的消费者**（这是 v23 真凶的守卫）。
    ///
    /// 判据：展开后不再有 `ExtractValue`；且每条被改写成 `Copy` 的指令，其操作数（`Load` 的结果）
    /// 的**定义指令**在同一块的序里**排在它之前**。
    #[test]
    fn materialized_load_precedes_its_consumer() {
        let (mut f, agg_v, slot) = fixture();
        let mut places = Places::default();
        places.set(agg_v, Place::Mem(slot));
        let cs = materialize_memory_uses(&mut f, &mut places).expect("materialize");
        assert!(cs.total() > 0, "夹具必须真的改动了东西");
        for (b, bd) in f.dfg.blocks() {
            let order: Vec<Inst> = bd.inst_order.clone();
            let pos = |i: Inst| order.iter().position(|&x| x == i).expect("指令在块序里");
            for (k, &ii) in order.iter().enumerate() {
                let inst = f.dfg.inst_data(ii);
                assert_ne!(
                    inst.opcode,
                    Opcode::ExtractValue,
                    "内存档 extractvalue 必须已被物化：{inst:?}"
                );
                if inst.opcode != Opcode::Copy {
                    continue;
                }
                let src = inst.operands[0];
                let ValueDef::Inst(def_ii, _) = f.dfg.value_data(src).def else {
                    continue;
                };
                assert!(
                    pos(def_ii) < k,
                    "块的 {b:?} 里：Copy 排在它操作数的定义之前（use before def）——\
                     这正是 v23 收尾那个真凶的形状"
                );
            }
        }
    }

    /// ABI 片段在入口恢复对象后，字段使用与普通内存对象走同一条物化路径。
    #[test]
    fn register_parameter_extract_has_valid_ssa_after_materialization() {
        let ctx = TypeContext::new();
        let agg = ctx
            .borrow_mut()
            .struct_anon(vec![TypeId::I32, TypeId::I32], false);
        let sig = FunctionSignature::new(&[(agg, "s")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("seg_extract", ctx, sig);
        let (e, ps) = b.create_block_with_params(&[(agg, "s")]);
        b.switch_to_block(e);
        let e1 = b.extract_value(ps[0], 1);
        b.ret(&[e1]);
        let mut f = b.finish().expect("build");
        let machine = crate::arch::x86::TargetMachine::new();
        let registry = forge_abi::builtin::registry().unwrap();
        let edges =
            super::super::plan::plan_abi_edges(&f, &machine, &registry, "win64", None).unwrap();
        let mut places = Places::default();
        super::super::agg_param::expand_large_agg_params(&mut f, &edges, &mut places).unwrap();
        materialize_memory_uses(&mut f, &mut places).expect("materialize");
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        assert_eq!(f.param_types(), vec![TypeId::I64]);
    }

    /// **物化相幂等**：同一函数跑第二遍零改动。
    #[test]
    fn materialize_is_idempotent() {
        let (mut f, agg_v, slot) = fixture();
        let mut places = Places::default();
        places.set(agg_v, Place::Mem(slot));
        let first = materialize_memory_uses(&mut f, &mut places).expect("first");
        assert!(first.total() > 0);
        let second = materialize_memory_uses(&mut f, &mut places).expect("second");
        assert_eq!(second.total(), 0, "第二遍不应再有改动：{second:?}");
    }
}
