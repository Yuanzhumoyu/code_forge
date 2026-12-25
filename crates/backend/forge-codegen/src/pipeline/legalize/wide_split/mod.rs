//! 合法化 pass：**宽值的多寄存器表示**（将 `bits > int_widths().max()` 的宽整数一次拆为 n 个原生宽 SSA 肢）。
//! ABI 先完成跨调用边界物化，本 pass 再拆分内部宽值，最后由 IntWidth 处理非原生窄整数。

use super::*;

// 子模块通过 `use super::*` 共享这些名字（`pub(super) use` 才对外可见）。
pub(super) use forge_ir::ir::constant::canonical_int;
pub(super) use forge_ir::ir::opcode::Opcode;
pub(super) use forge_ir::util::big::Big;
pub(super) use forge_ir::*;

mod arith;
#[cfg(test)]
mod arithmetic_tests;
pub(super) mod bit_ops;
#[cfg(test)]
mod bit_ops_tests;
mod bitcount;
mod checked;
#[cfg(test)]
pub(super) mod checked_tests;
mod cmp;
#[cfg(test)]
mod comparison_tests;
mod control_flow;
#[cfg(test)]
mod control_flow_tests;
#[cfg(test)]
pub(super) mod conversion_tests;
#[cfg(test)]
mod division_tests;
mod emit;
mod guard;
pub(super) mod mem;
#[cfg(test)]
mod mem_tests;
mod mul;
mod pointer;
pub(super) mod saturating;
#[cfg(test)]
mod saturating_tests;
pub(super) mod shift;
#[cfg(test)]
mod shift_tests;
#[cfg(test)]
mod tests;

use arith::{
    add_sub, bitwise, const_limbs, ext_from_narrow, not_limbs, reduce_narrow, select_wide,
};
pub(super) use checked::is_checked;
use cmp::compare;
use control_flow::normalize_branch_conditions;
use emit::{LimbEmitter, mask_of};
use guard::guard_no_wide_left;
use mem::{load_limbs, store_limbs};
use mul::mul_limbs;

/// 一个宽值的 n 个肢（下标 0 = 最低肢）。
type Limbs = smallvec::SmallVec<[Value; 4]>;

/// 软上限：超过就 fail-closed（64 肢 @W=64 = 4096 位；O(n²) 算法再宽已不现实）。
pub(super) const MAX_WIDE_BITS: u32 = 4096;

/// 肢数。
fn limb_count(bits: u32, w: u32) -> usize {
    bits.div_ceil(w) as usize
}

fn is_wide_int(store: &forge_ir::ir::types::TypeStore, ty: TypeId, w: u32) -> bool {
    store.is_int(ty) && store.scalar_bits(ty).map(|b| b > w).unwrap_or(false)
}

/// 宽值多寄存器表示 pass。
pub(crate) struct WideSplitPass;

impl<M: TargetMachine> LegalizePass<M> for WideSplitPass {
    fn name(&self) -> &'static str {
        "wide-split"
    }

    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let caps = crate::pipeline::integer_caps::IntegerCaps::for_machine(ctx.machine)?;
        // 前面的数值展开也会产生浮点位图；进入宽整数拆肢前统一物化跨载体位重解释。
        let mut changes = super::float_materialize::expand(
            func,
            u32::from(ctx.machine.reg_info().value_gpr_class().bits()),
        )?;
        let native_rotate = ctx.machine.lowering().supports_native_rotate();
        changes.merge(split_with_caps(func, caps.limb_bits(), native_rotate)?);
        Ok(changes)
    }
}

/// 仅处理函数内部算术（单测默认入口）。
#[cfg(test)]
pub(super) fn split(func: &mut Function, w: u32) -> Result<ChangeSet, IrError> {
    split_with_caps(func, w, false)
}

fn split_with_caps(func: &mut Function, w: u32, native_rotate: bool) -> Result<ChangeSet, IrError> {
    let mut changes = pointer::normalize(func, w);
    changes.merge(normalize_branch_conditions(func, w));
    let types_ctx = func.types.clone();

    // ① 收集宽值（指令结果 + 块参数）；超上限或不可行时明确报错。
    let mut wide: Vec<Value> = Vec::new();
    // 宽值**块参数**（phi）：先记下来，稍后两阶段拆肢（见下面的 ③.5）。
    let mut wide_phis: Vec<(Block, usize, Value)> = Vec::new();
    {
        let store = types_ctx.borrow();
        let entry = func.entry();
        for (b, bd) in func.dfg.blocks() {
            for (idx, &pv) in bd.param_values.iter().enumerate() {
                if !is_wide_int(&store, func.dfg.value_type(pv).unwrap_or(TypeId::VOID), w) {
                    continue;
                }
                if b == entry {
                    // 入口必须先按 ABI 对象片段物化；算术肢不能代替传输载体。
                    return Err(wide_shape_unsupported("入口宽值尚未按 ABI 片段物化"));
                }
                wide_phis.push((b, idx, pv));
            }
            for &ii in bd.inst_order.iter() {
                let inst = func.dfg.inst_data(ii);
                // 聚合展开保留墓碑的结果身份供后续映射使用；其类型不代表活指令。
                if inst.is_tombstone() {
                    continue;
                }
                for r in inst.results.iter() {
                    let ty = func.dfg.value_type(*r).unwrap_or(TypeId::VOID);
                    if !is_wide_int(&store, ty, w) {
                        continue;
                    }
                    let bits = store.scalar_bits(ty).unwrap_or(0);
                    if bits > MAX_WIDE_BITS {
                        return Err(wide_shape_unsupported("宽值位宽超过软上限 4096"));
                    }
                    wide.push(*r);
                }
            }
        }
    }
    let has_scalar_expansion = func.dfg.insts().any(|(_, i)| {
        !i.is_tombstone()
            && (is_checked(i.opcode)
                || saturating::handles(i.opcode)
                || bit_ops::handles(i.opcode)
                || shift::needs_expansion(func, i, w, native_rotate))
    });
    if wide.is_empty() && wide_phis.is_empty() && !has_scalar_expansion {
        return Ok(changes);
    }

    // 同目标多条边可能传不同宽值。先拆边，下面按前驱回填肢才有唯一来源；
    // 不能把第一条边的实参复制到所有出口（8/16/32 位肢同样受影响）。
    if !wide_phis.is_empty() {
        let mut split = None;
        if crate::pipeline::param_copies::split_param_edges(func, &mut split) {
            *func = split.expect("edge splitting owns the function");
        }
    }

    // ② 可行性：本 pass 不覆盖的形态**明确失败**（绝不静默把宽值留给 isel）
    if let Err(op) = is_fully_supported(func, &types_ctx, w) {
        return Err(wide_shape_unsupported(&format!(
            "宽值指令形态 {op:?} 未覆盖（操作数或结果是宽整数）"
        )));
    }

    // ③ 逐值建肢 + 改写使用点（迭代到不动点：SSA 定义可能跨块，无法保证按拓扑序遍历）
    let mut parts: forge_ir::entity::map::SecondaryMap<Value, Limbs> =
        forge_ir::entity::map::SecondaryMap::new();
    let mut e = LimbEmitter::new(func);
    let mut kills: Vec<Inst> = Vec::new();
    // ③.5(a) **宽值块参数（phi）拆肢——前半**（v27 M6-74）。
    //
    // 为什么必须先于不动点循环：使用点在循环里通过 `reg(parts, v)` 取肢，而它对未知值
    // 返回**空肢** ⇒ phi 的肢句柄必须在循环**之前**登记好。肢的**内容**（前驱实参的肢）
    // 则要等循环跑完才算得出来，所以回填在前驱侧留到 (b)。
    //
    // 逐块**从后往前**：替换会改变同块后续参数的下标，倒序才能保证 `idx` 仍有效。
    let mut phi_limbs: Vec<(Block, usize, Value)> = Vec::new();
    if !wide_phis.is_empty() {
        let limb_ty = e.limb_ty(w);
        let mut by_block: std::collections::BTreeMap<u32, (Block, Vec<(usize, Value)>)> =
            std::collections::BTreeMap::new();
        for &(b, idx, pv) in wide_phis.iter() {
            by_block
                .entry(b.index())
                .or_insert_with(|| (b, Vec::new()))
                .1
                .push((idx, pv));
        }
        for (_bk, (b, mut items)) in by_block {
            items.sort_by_key(|(idx, _)| std::cmp::Reverse(*idx));
            for (idx, pv) in items {
                let bits = types_ctx
                    .borrow()
                    .scalar_bits(e.func.dfg.value_type(pv).unwrap_or(TypeId::VOID))
                    .unwrap_or(0);
                let n = limb_count(bits, w);
                let tys: Vec<TypeId> = std::iter::repeat_n(limb_ty, n).collect();
                let limbs = e.func.split_block_param_shallow(b, idx, &tys);
                if limbs.len() == n {
                    phi_limbs.push((b, idx, pv));
                    parts.insert(pv, limbs.iter().copied().collect());
                }
            }
        }
    }

    // 已处理的指令：**必须**记住，否则不动点循环会反复处理同一条（死循环）。
    let mut done: std::collections::HashSet<Inst> = std::collections::HashSet::new();
    loop {
        let mut progress = false;
        let blocks: Vec<Block> = e.func.dfg.blocks().map(|(b, _)| b).collect();
        for b in blocks {
            let insts: Vec<Inst> = e.func.dfg.block(b).inst_order.clone();
            for ii in insts {
                if done.contains(&ii) {
                    continue;
                }
                if rewrite_one(
                    &mut e,
                    &mut parts,
                    &mut kills,
                    ii,
                    w,
                    native_rotate,
                    &types_ctx,
                )? {
                    done.insert(ii);
                    progress = true;
                }
            }
        }
        // 本轮只遍历快照；批量提交后，下一轮才能处理新产生的可展开指令。
        e.commit();
        if !progress {
            break;
        }
    }

    // ③.5(b) **宽值块参数（phi）拆肢——后半**：把每条入边上的宽实参换成它的肢。
    for (b, idx, _pv) in phi_limbs.iter() {
        let preds: Vec<Block> = e.func.predecessors().get(*b).cloned().unwrap_or_default();
        for pred in preds {
            let Some(arg) = terminator_arg(e.func, pred, *b, *idx) else {
                continue;
            };
            let repl: Vec<Value> = parts
                .get(arg)
                .map(|l: &Limbs| l.iter().copied().collect())
                .unwrap_or_default();
            if !repl.is_empty() {
                e.func.splice_terminator_args(pred, *b, *idx, &repl);
            }
        }
    }

    // ④ 清理原宽指令（此时已无使用者），再跑泄漏守卫
    for ii in kills {
        e.kill(ii);
    }
    guard_no_wide_left(e.func, &types_ctx, w)?;

    changes.merge(ChangeSet {
        new_insts: e.created,
        new_values: e.created,
        new_consts: e.consts,
        sret: false,
    });
    Ok(changes)
}

/// 读 `pred` 终结符传给 `target` 的第 `idx` 个实参（四种分支形态）。
fn terminator_arg(func: &Function, pred: Block, target: Block, idx: usize) -> Option<Value> {
    if let Some(view) = func.dfg.term_asm_br(pred) {
        return view
            .edges
            .into_iter()
            .find(|e| e.target == target)?
            .args
            .get(idx)
            .copied();
    }
    use forge_ir::ir::terminator::TermKind;
    match func.dfg.term_kind(pred)? {
        TermKind::Jump => {
            let (t, args) = func.dfg.term_jump(pred)?;
            (t == target).then(|| args.get(idx).copied()).flatten()
        }
        TermKind::Branch => {
            let (_, t, targs, e, eargs) = func.dfg.term_branch(pred)?;
            if t == target {
                targs.get(idx).copied()
            } else if e == target {
                eargs.get(idx).copied()
            } else {
                None
            }
        }
        TermKind::Switch => {
            let view = func.dfg.term_switch(pred)?;
            if view.default_block == target
                && let Some(v) = view.default_args.get(idx)
            {
                return Some(*v);
            }
            for c in view.cases.iter() {
                if c.target == target
                    && let Some(v) = c.args.get(idx)
                {
                    return Some(*v);
                }
            }
            None
        }
        TermKind::Invoke => {
            let (_, _, _, n, nargs, u, uargs) = func.dfg.term_invoke(pred)?;
            if n == target {
                nargs.get(idx).copied()
            } else if u == target {
                uargs.get(idx).copied()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 本 pass 的处理能力判断：任何一处不支持都在改写前报错。
fn is_fully_supported(
    func: &Function,
    types_ctx: &forge_ir::ir::types::TypeContext,
    w: u32,
) -> Result<(), Opcode> {
    let store = types_ctx.borrow();
    for (b, bd) in func.dfg.blocks() {
        // `ret` 的宽操作数不在 `inst.operands`（终结符单独存），必须单独看，
        // 否则会绕过可行性判断、直到泄漏守卫才报（M1b 实测）。
        if let Some(vals) = func.dfg.term_return_values(b)
            && vals
                .iter()
                .any(|v| is_wide_int(&store, func.dfg.value_type(*v).unwrap_or(TypeId::VOID), w))
        {
            return Err(Opcode::Ret);
        }
        for &ii in bd.inst_order.iter() {
            let d = func.dfg.inst_data(ii);
            if d.is_tombstone() {
                continue;
            }
            let touches =
                d.results.iter().chain(d.operands.iter()).any(|v| {
                    is_wide_int(&store, func.dfg.value_type(*v).unwrap_or(TypeId::VOID), w)
                });
            if !touches {
                continue;
            }
            let ok = match d.opcode {
                Opcode::Iconst
                | Opcode::Copy
                | Opcode::Iadd
                | Opcode::Isub
                | Opcode::Band
                | Opcode::Bor
                | Opcode::Bxor
                | Opcode::Icmp
                | Opcode::Ireduce
                | Opcode::Sextend
                | Opcode::Uextend
                | Opcode::Load
                | Opcode::Store
                | Opcode::Select
                | Opcode::Bnot
                | Opcode::Imul => true,
                op if is_checked(op) => true,
                op if saturating::handles(op) => true,
                op if bit_ops::handles(op) => true,
                op if shift::handles(op) => true,
                // 返回打包用栈缓冲（Alloca/Store/Load），不依赖 Vinsert lane 规则
                Opcode::Alloca => true,
                _ => false, // Div/Rem/Call/… ⇒ 回退
            };
            if !ok {
                // 返回**具体 opcode**：失败消息里点名它，比"存在未覆盖的宽值指令形态"
                // 好查一百倍（v27 M6-56 实测：正是这条诊断让我们一眼看到是哪种形态）。
                return Err(d.opcode);
            }
        }
    }
    Ok(())
}

/// 读取 Iconst 自身位宽内的无符号位图；更宽的 Big 常量交给拆肢路径。
fn constant_of(func: &Function, v: Value) -> Option<u128> {
    let ValueDef::Inst(ci, _) = func.dfg.value_data(v).def else {
        return None;
    };
    let d = func.dfg.inst_data_opt(ci)?;
    if d.opcode != Opcode::Iconst {
        return None;
    }
    let bits = func.types.borrow().scalar_bits(func.dfg.value_type(v)?)?;
    if bits > 128 {
        return None;
    }
    let raw = match d.immediates.first()? {
        Immediate::Const(cid) => func.constants.bits(*cid)?.bits,
        Immediate::Int(val) => *val as u128,
        _ => return None,
    };
    // 常量池采用符号扩展规范形。高位非零的 i32 计数不能当作 u128 再取模：
    // 例如 0x80000000 % 31 = 2，符号扩展后的 u128 % 31 则为 6。
    Some(forge_ir::ir::constant::mask_to_bits(raw, bits))
}

/// 处理一条指令；返回是否"动了手"。
fn rewrite_one(
    e: &mut LimbEmitter<'_>,
    parts: &mut forge_ir::entity::map::SecondaryMap<Value, Limbs>,
    kills: &mut Vec<Inst>,
    ii: Inst,
    w: u32,
    native_rotate: bool,
    types_ctx: &forge_ir::ir::types::TypeContext,
) -> Result<bool, IrError> {
    if e.func.dfg.inst_data(ii).is_tombstone() {
        return Ok(false);
    }
    let d = e.func.dfg.inst_data(ii).clone();
    let store = types_ctx.borrow();
    let ty_of = |v: Value| e.func.dfg.value_type(v).unwrap_or(TypeId::VOID);
    let wide_results: Vec<Value> = d
        .results
        .iter()
        .copied()
        .filter(|v| is_wide_int(&store, ty_of(*v), w))
        .collect();
    let wide_operands: Vec<Value> = d
        .operands
        .iter()
        .copied()
        .filter(|v| is_wide_int(&store, ty_of(*v), w))
        .collect();
    if wide_results.is_empty()
        && wide_operands.is_empty()
        && !is_checked(d.opcode)
        && !saturating::handles(d.opcode)
        && !bit_ops::handles(d.opcode)
        && !shift::needs_expansion(e.func, &d, w, native_rotate)
    {
        return Ok(false);
    }
    // ready：所有宽操作数的肢都已就绪
    let ready = wide_operands.iter().all(|v| parts.get(*v).is_some());
    if !ready {
        return Ok(false);
    }
    fn reg(parts: &forge_ir::entity::map::SecondaryMap<Value, Limbs>, v: Value) -> Limbs {
        parts.get(v).cloned().unwrap_or_default()
    }
    if bit_ops::handles(d.opcode) {
        bit_ops::rewrite(e, parts, ii, w)?;
        kills.push(ii);
        return Ok(true);
    }
    if shift::needs_expansion(e.func, &d, w, native_rotate) {
        shift::rewrite(e, parts, ii, w)?;
        kills.push(ii);
        return Ok(true);
    }
    if is_checked(d.opcode) || saturating::handles(d.opcode) {
        let bits = store.scalar_bits(ty_of(d.operands[0])).unwrap();
        let result_ty = ty_of(d.results[0]);
        let mut operands = Vec::new();
        for &v in &d.operands {
            operands.push(if bits > w {
                reg(parts, v)
            } else {
                ext_from_narrow(e, ii, v, w, 1, false, bits)
            });
        }
        let result = if saturating::handles(d.opcode) {
            saturating::lower(e, ii, &operands[0], &operands[1], w, bits, d.opcode)
        } else {
            let (result, flag) =
                checked::lower(e, ii, &operands[0], &operands[1], w, bits, d.opcode);
            e.func.replace_all_uses(d.results[1], flag);
            result
        };
        if bits > w {
            parts.insert(d.results[0], result);
        } else {
            let value = reduce_narrow(e, ii, &result, w, result_ty);
            e.func.replace_all_uses(d.results[0], value);
        }
        kills.push(ii);
        return Ok(true);
    }

    match d.opcode {
        Opcode::Iconst => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let n = limb_count(bits, w);
            let cid = d.immediates.iter().find_map(|im| match im {
                Immediate::Const(c) => Some(*c),
                _ => None,
            });
            let Some(cid) = cid else {
                return Err(wide_shape_unsupported("宽值常量缺少常量池条目"));
            };
            let ls = const_limbs(e, ii, cid, w, n);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Copy => {
            let (Some(r), Some(src)) = (
                wide_results.first().copied(),
                wide_operands.first().copied(),
            ) else {
                return Ok(false);
            };
            parts.insert(r, reg(parts, src));
            kills.push(ii);
            Ok(true)
        }
        Opcode::Iadd | Opcode::Isub => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            if wide_operands.len() < 2 {
                return Err(wide_shape_unsupported(
                    "宽值 Iadd/Isub 的操作数不是宽值（ABI 拆分后的混形，不在 wide_split 覆盖内）",
                ));
            }
            let (a, b) = (reg(parts, wide_operands[0]), reg(parts, wide_operands[1]));
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let ls = add_sub(e, ii, &a, &b, w, bits, d.opcode == Opcode::Iadd);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Band | Opcode::Bor | Opcode::Bxor => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            if wide_operands.len() < 2 {
                return Err(wide_shape_unsupported(
                    "宽值位运算的操作数不是宽值（ABI 拆分后的混形，不在 wide_split 覆盖内）",
                ));
            }
            let (a, b) = (reg(parts, wide_operands[0]), reg(parts, wide_operands[1]));
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let ls = bitwise(e, ii, &a, &b, w, bits, d.opcode);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Select => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            // operands = [cond, then, else]
            let (a, b) = (reg(parts, d.operands[1]), reg(parts, d.operands[2]));
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let ls = select_wide(e, ii, d.operands[0], &a, &b, w, bits);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Icmp => {
            let Some(r) = d.results.first().copied() else {
                return Ok(false);
            };
            let Some(cc) = d.immediates.iter().find_map(|im| match im {
                Immediate::IntCC(c) => Some(*c),
                _ => None,
            }) else {
                return Err(wide_shape_unsupported("宽值比较缺少条件码"));
            };
            let (a, b) = (reg(parts, wide_operands[0]), reg(parts, wide_operands[1]));
            let bits = store.scalar_bits(ty_of(wide_operands[0])).unwrap_or(0);
            let out = compare(e, ii, &a, &b, cc, w, bits);
            e.rewrite_in_place(ii, Opcode::Copy, &[out]);
            let _ = r;
            Ok(true)
        }
        Opcode::Ireduce => {
            let Some(src) = wide_operands.first().copied() else {
                return Ok(false);
            };
            let Some(r) = d.results.first().copied() else {
                return Ok(false);
            };
            let a = reg(parts, src);
            let to_ty = ty_of(r);
            if is_wide_int(&store, to_ty, w) {
                parts.insert(
                    r,
                    arith::resize_limbs(
                        e,
                        ii,
                        &a,
                        w,
                        store.scalar_bits(ty_of(src)).unwrap(),
                        store.scalar_bits(to_ty).unwrap(),
                        false,
                    ),
                );
                kills.push(ii);
                return Ok(true);
            }
            let out = reduce_narrow(e, ii, &a, w, to_ty);
            e.rewrite_in_place(ii, Opcode::Copy, &[out]);
            Ok(true)
        }
        Opcode::Sextend | Opcode::Uextend => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            let Some(src) = d.operands.first().copied() else {
                return Ok(false);
            };
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let n = limb_count(bits, w);
            let ls = if is_wide_int(&store, ty_of(src), w) {
                arith::resize_limbs(
                    e,
                    ii,
                    &reg(parts, src),
                    w,
                    store.scalar_bits(ty_of(src)).unwrap(),
                    bits,
                    d.opcode == Opcode::Sextend,
                )
            } else {
                ext_from_narrow(e, ii, src, w, n, d.opcode == Opcode::Sextend, bits)
            };
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Load => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let ls = load_limbs(e, ii, d.operands[0], w, bits);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Store => {
            let Some(src) = wide_operands.first().copied() else {
                return Ok(false);
            };
            let bits = store.scalar_bits(ty_of(src)).unwrap_or(0);
            let ls = reg(parts, src);
            let ptr = d.operands[1];
            store_limbs(e, ii, &ls, ptr, w, bits);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Bnot => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            let a = reg(parts, wide_operands[0]);
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let ls = not_limbs(e, ii, &a, w, bits);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        Opcode::Imul => {
            let Some(r) = wide_results.first().copied() else {
                return Ok(false);
            };
            let (a, b) = (reg(parts, wide_operands[0]), reg(parts, wide_operands[1]));
            let bits = store.scalar_bits(ty_of(r)).unwrap_or(0);
            let ls = mul_limbs(e, ii, &a, &b, w, bits);
            parts.insert(r, ls);
            kills.push(ii);
            Ok(true)
        }
        _ => Ok(false),
    }
}
