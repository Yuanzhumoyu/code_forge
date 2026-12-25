//! AeGraphPass — 单趟 Acyclic E-Graph 优化通道（Phase 2，对标 Cranelift aegraph）。
//!
//! 在单次支配树前序遍历中融合：
//! 1. **Scoped Hash-Consing GVN**：带作用域回溯的规范化表达式表（含可交换算子排序），
//!    以近 O(1) 消除跨支配块冗余纯计算；
//! 2. **KnownBits 位级化简**：消除被高零位覆盖的冗余 `Band` 掩码、恒等 `Bor`/`Bxor`
//!    及全已知常量表达式；
//! 3. **代数与位运算重写**：在等价类内同步折叠恒等元、吸收元、自反比较与冗余 select；
//! 4. **MemorySSA 驱动的跨块 Load 消除与 Store-to-Load 转发**：沿 `clobbering_access`
//!    直接命中支配 `Store` 或相同 `(MemoryRegion, TypeId, MemoryAccessId)` 的支配 `Load`。

use crate::{
    OptimizationPass, PassResult, const_value::ConstValue, scalar::const_fold::fold_opcode,
};
use forge_ir::analysis::alias::{AliasAnalysis, AliasResult, MemoryEffects, MemoryRegion};
use forge_ir::analysis::known_bits::KnownBits;
use forge_ir::analysis::memory_ssa::{MemoryAccessId, MemoryNode};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use std::collections::HashMap;

/// 单趟 Acyclic E-Graph 优化通道。
#[derive(Default)]
pub struct AeGraphPass;

impl AeGraphPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for AeGraphPass {
    fn name(&self) -> &'static str {
        "aegraph"
    }

    fn description(&self) -> &'static str {
        "Single-pass Acyclic E-Graph (Scoped GVN + KnownBits + Algebraic + MemorySSA Load Opt)"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        run_aegraph(func)
    }
}

/// 规范化纯表达式键（Scoped Hash-Consing）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ExprKey {
    opcode: Opcode,
    result_ty: TypeId,
    operands: smallvec::SmallVec<[Value; 4]>,
    immediates: smallvec::SmallVec<[Immediate; 2]>,
    flags: u32,
}

/// MemorySSA 作用域 Load 复用键。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LoadKey {
    region: MemoryRegion,
    ty: TypeId,
    clobber: MemoryAccessId,
    /// 保留端序标志（`LITTLE_ENDIAN`/`BIG_ENDIAN`），不同端序的 Load 绝不能互相复用。
    endian_bits: u16,
}

fn is_commutative(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Iadd | Opcode::Imul | Opcode::Band | Opcode::Bor | Opcode::Bxor
    )
}

fn is_pure_gvn_candidate(inst: &Instruction) -> bool {
    if inst.results.len() != 1 || inst.opcode.has_side_effect() {
        return false;
    }
    let eff = MemoryEffects::of(inst);
    if eff.reads || eff.writes || eff.ordered {
        return false;
    }
    !matches!(
        inst.opcode,
        Opcode::Alloca
            | Opcode::StackAddr
            | Opcode::Call
            | Opcode::CallIndirect
            | Opcode::Load
            | Opcode::Store
            | Opcode::Copy
            | Opcode::Nop
            | Opcode::Jmp
            | Opcode::Br
            | Opcode::Ret
            | Opcode::Switch
            | Opcode::Unreachable
            | Opcode::Trap
            | Opcode::Invoke
            | Opcode::InlineAsm
    )
}

fn int_bit_width(func: &Function, ty: TypeId) -> Option<u32> {
    if !func.types.is_int(ty) {
        return None;
    }
    let bits = func.types.scalar_bits(ty)?;
    (bits > 0 && bits <= 128).then_some(bits)
}

/// 运行单趟 Acyclic E-Graph 优化（供外部测试与管线直接调用）。
pub fn run_aegraph(func: &mut Function) -> Result<PassResult, IrError> {
    let Some(entry) = func.entry_block else {
        return Ok(PassResult::default());
    };

    let dom = func.dominator_tree();
    let mssa = func.memory_ssa();
    let kb_map = func.known_bits();
    let aa = AliasAnalysis::new();

    // 支配树子节点表（确保外层作用域严格支配内层作用域）。
    let mut children: SecondaryMap<Block, Vec<Block>> = SecondaryMap::new();
    for (block, _) in func.dfg.blocks() {
        if block != entry
            && let Some(parent) = dom.idom(block)
        {
            children.get_mut_or_default(parent).push(block);
        }
    }

    // 轻量常量索引（1..=128 位整数常量）。
    let mut const_u128: SecondaryMap<Value, u128> = SecondaryMap::new();
    // 精确标量常量表（含整数、IEEE 浮点与布尔），用于与 `const_fold` 共用舍入与位宽边界。
    let mut const_vals: SecondaryMap<Value, ConstValue> = SecondaryMap::new();
    for (_, bdata) in func.dfg.blocks() {
        for &ii in &bdata.inst_order {
            let inst = func.dfg.inst_data(ii);
            if matches!(inst.opcode, Opcode::Iconst | Opcode::Fconst)
                && let Some(&res) = inst.results.first()
                && let Some(cid) = inst.immediates.first().and_then(|i| i.as_const())
            {
                if inst.opcode == Opcode::Iconst
                    && let Some(bv) = func.constants.bits(cid)
                {
                    const_u128.insert(res, bv.bits);
                }
                if let Some(res_ty) = func.dfg.value_type(res)
                    && let Some(cv) = ConstValue::decode(&func.constants, cid, inst.opcode, res_ty)
                {
                    const_vals.insert(res, cv);
                }
            }
        }
    }

    // 作用域表 + 回滚日志（避免每块克隆整个 HashMap）。
    let mut expr_table: HashMap<ExprKey, Value> = HashMap::new();
    let mut expr_log: Vec<ExprKey> = Vec::new();
    let mut load_table: HashMap<LoadKey, Value> = HashMap::new();
    let mut load_log: Vec<LoadKey> = Vec::new();

    // 并查集风格的等价类代表映射（Value -> 规范代表 Value）。
    let mut canon: SecondaryMap<Value, Value> = SecondaryMap::new();
    // 延迟提交替换列表：(被消除指令, 原结果值, 替换为的代表值)。
    let mut replacements: Vec<(Inst, Value, Value)> = Vec::new();
    // 常量折叠为 Iconst：(指令, 原结果值, 目标类型, 常量值)。
    let mut const_folds: Vec<(Inst, Value, TypeId, u128)> = Vec::new();
    // 通用精确常量折叠（含浮点/位转换）：就地重写为 Iconst/Fconst 以保留原 SSA 结果值。
    let mut typed_const_folds: Vec<(Inst, ConstValue)> = Vec::new();
    // 通用乘法强度削减：(原 Imul 指令, 源值, 类型, 移位量 k, 是否再加源值 [即 * (2^k + 1)])。
    let mut mul_reductions: Vec<(Inst, Value, TypeId, u32, bool)> = Vec::new();
    // 循环旋转习语识别：(原 Bor 指令, 被旋转值 x, 结果类型, 左旋位数 k)。
    let mut rotl_folds: Vec<(Inst, Value, TypeId, u32)> = Vec::new();

    enum Frame {
        Enter(Block),
        Leave(usize, usize),
    }
    let mut stack = vec![Frame::Enter(entry)];
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Leave(expr_mark, load_mark) => {
                while expr_log.len() > expr_mark {
                    if let Some(k) = expr_log.pop() {
                        expr_table.remove(&k);
                    }
                }
                while load_log.len() > load_mark {
                    if let Some(k) = load_log.pop() {
                        load_table.remove(&k);
                    }
                }
            }
            Frame::Enter(block) => {
                stack.push(Frame::Leave(expr_log.len(), load_log.len()));
                let insts: Vec<Inst> = func
                    .dfg
                    .block_opt(block)
                    .map(|b| b.inst_order.clone())
                    .unwrap_or_default();

                for ii in insts {
                    let inst = func.dfg.inst_data(ii);
                    let Some(&res) = inst.results.first() else {
                        continue;
                    };
                    let Some(res_ty) = func.dfg.value_type(res) else {
                        continue;
                    };

                    // 0. Copy 透传：直接并入源等价类。
                    if inst.opcode == Opcode::Copy && inst.operands.len() == 1 {
                        let src = resolve_canon(&canon, inst.operands[0]);
                        if src != res {
                            canon.insert(res, src);
                            replacements.push((ii, res, src));
                        }
                        continue;
                    }

                    // 1. MemorySSA 驱动的跨块 Store-to-Load 转发 & 支配冗余 Load 消除。
                    if matches!(inst.opcode, Opcode::Load | Opcode::Fload)
                        && !inst.mem_flags.contains(MemFlags::VOLATILE)
                        && !inst.operands.is_empty()
                    {
                        let eff = MemoryEffects::of(inst);
                        if !eff.ordered
                            && let Some(load_access) = aa.access(func, inst)
                        {
                            let clobber = mssa.clobbering_access(func, &aa, ii, 64);
                            // 1a) 若 clobber 恰好是支配当前块的同地址同类型 Store，直接转发值！
                            if let MemoryNode::Def {
                                block: def_blk,
                                inst: def_ii,
                                ..
                            } = *mssa.node(clobber)
                                && dom.dominates(def_blk, block)
                            {
                                let store_inst = func.dfg.inst_data(def_ii);
                                if matches!(store_inst.opcode, Opcode::Store | Opcode::Fstore)
                                    && !store_inst.mem_flags.contains(MemFlags::VOLATILE)
                                    && store_inst.operands.len() >= 2
                                    && (store_inst.mem_flags
                                        & (MemFlags::LITTLE_ENDIAN | MemFlags::BIG_ENDIAN))
                                        == (inst.mem_flags
                                            & (MemFlags::LITTLE_ENDIAN | MemFlags::BIG_ENDIAN))
                                    && let Some(store_access) = aa.access(func, store_inst)
                                    && load_access.region.alias(store_access.region)
                                        == AliasResult::MustAlias
                                    && load_access.region == store_access.region
                                    && func.dfg.value_type(store_inst.operands[0]) == Some(res_ty)
                                {
                                    let stored_val = resolve_canon(&canon, store_inst.operands[0]);
                                    canon.insert(res, stored_val);
                                    replacements.push((ii, res, stored_val));
                                    continue;
                                }
                            }
                            // 1b) 若支配作用域内已有同 (region, ty, clobber) 的 Load，直接复用！
                            if load_access.region.size.is_some() {
                                let key = LoadKey {
                                    region: load_access.region,
                                    ty: res_ty,
                                    clobber,
                                    endian_bits: (inst.mem_flags
                                        & (MemFlags::LITTLE_ENDIAN | MemFlags::BIG_ENDIAN))
                                        .bits(),
                                };
                                if let Some(&prev_val) = load_table.get(&key) {
                                    let rep = resolve_canon(&canon, prev_val);
                                    canon.insert(res, rep);
                                    replacements.push((ii, res, rep));
                                } else {
                                    load_table.insert(key, res);
                                    load_log.push(key);
                                }
                            }
                        }
                        continue;
                    }

                    if !is_pure_gvn_candidate(inst) {
                        continue;
                    }

                    // 规范化操作数（取当前等价类代表）。
                    let mut ops: smallvec::SmallVec<[Value; 4]> = inst
                        .operands
                        .iter()
                        .map(|&v| resolve_canon(&canon, v))
                        .collect();

                    // 1.5. 全操作数已知常量时复用 `fold_opcode` 做精确目标位宽与浮点舍入折叠。
                    if !ops.is_empty()
                        && !matches!(inst.opcode, Opcode::Iconst | Opcode::Fconst)
                        && ops.iter().all(|&v| const_vals.get(v).is_some())
                    {
                        let op_consts: smallvec::SmallVec<[ConstValue; 4]> = ops
                            .iter()
                            .filter_map(|&v| const_vals.get(v).cloned())
                            .collect();
                        if op_consts.len() == ops.len()
                            && let Ok(Some(folded)) =
                                fold_opcode(&inst.opcode, &op_consts, &inst.immediates, res_ty)
                        {
                            if let Some((big, _)) = folded.as_int() {
                                const_u128.insert(res, big.trunc_to_u128());
                            }
                            const_vals.insert(res, folded.clone());
                            typed_const_folds.push((ii, folded));
                            continue;
                        }
                    }

                    // 2. 代数恒等与 KnownBits 位级化简（不新建指令，直接归约到已有值或常量）。
                    if let Some(bw) = int_bit_width(func, res_ty) {
                        // 2a. 整数位宽转换恒等消除：
                        //   - 同宽 uextend/sextend/ireduce 直接归约为原值；
                        //   - ireduce(uextend(x, wide), T) / ireduce(sextend(x, wide), T) 当 ty(x) == T 时
                        //     直接归约为 x（关键：消除 rustc bool 经 alloca i8 产生的 uextend i1->i8 + ireduce i8->i1，
                        //     使上游 Icmp 直达 Branch，全仓激活后端 `[lower.BrCmp]` 融合！）。
                        if matches!(
                            inst.opcode,
                            Opcode::Ireduce | Opcode::Uextend | Opcode::Sextend
                        ) && ops.len() == 1
                        {
                            let src = ops[0];
                            if func.dfg.value_type(src) == Some(res_ty) {
                                canon.insert(res, src);
                                replacements.push((ii, res, src));
                                continue;
                            }
                            if inst.opcode == Opcode::Ireduce
                                && let Some(ValueDef::Inst(src_ii, 0)) =
                                    func.dfg.value_def(src).copied()
                            {
                                let src_inst = func.dfg.inst_data(src_ii);
                                if matches!(src_inst.opcode, Opcode::Uextend | Opcode::Sextend)
                                    && src_inst.operands.len() == 1
                                {
                                    let inner = resolve_canon(&canon, src_inst.operands[0]);
                                    if func.dfg.value_type(inner) == Some(res_ty) {
                                        canon.insert(res, inner);
                                        replacements.push((ii, res, inner));
                                        continue;
                                    }
                                }
                            }
                        }
                        let mask = KnownBits::mask(bw);
                        if let Some(sim) = simplify_scalar(
                            inst.opcode,
                            &ops,
                            &inst.immediates,
                            bw,
                            mask,
                            &const_u128,
                            &kb_map,
                        ) {
                            match sim {
                                Simplified::Value(target) => {
                                    canon.insert(res, target);
                                    replacements.push((ii, res, target));
                                    continue;
                                }
                                Simplified::Constant(c) => {
                                    const_u128.insert(res, c & mask);
                                    const_folds.push((ii, res, res_ty, c & mask));
                                    continue;
                                }
                            }
                        }
                        // 2b. 通用整数乘法强度削减：
                        //   x * 2^k     -> x << k
                        //   x * (2^k+1) -> (x << k) + x  (k in 1..=3，覆盖 *3 / *5 / *9)
                        //   全架构收益（x86 LEA / AArch64 shifted-add / RISC-V sh1add 或 slli+add）。
                        if inst.opcode == Opcode::Imul && ops.len() == 2 && bw >= 8 {
                            let pair = if let Some(&c) = const_u128.get(ops[1]) {
                                Some((ops[0], c & mask))
                            } else if let Some(&c) = const_u128.get(ops[0]) {
                                Some((ops[1], c & mask))
                            } else {
                                None
                            };
                            if let Some((src, c)) = pair {
                                if c > 1 && c.is_power_of_two() && c.trailing_zeros() < bw {
                                    mul_reductions.push((
                                        ii,
                                        src,
                                        res_ty,
                                        c.trailing_zeros(),
                                        false,
                                    ));
                                    continue;
                                }
                                if matches!(c, 3 | 5 | 9) {
                                    let k = (c - 1).trailing_zeros();
                                    if k < bw {
                                        mul_reductions.push((ii, src, res_ty, k, true));
                                        continue;
                                    }
                                }
                            }
                        }
                        // 2c. 通用循环旋转习语识别：
                        //   (x << k) | (x >> (W - k)) 或 (x >> (W - k)) | (x << k) -> Rotl(x, k)
                        //   与架构无关，后端支持原生旋转指令（如 x86 ROL/ROR）时可 3->1 融合。
                        if inst.opcode == Opcode::Bor
                            && ops.len() == 2
                            && matches!(bw, 32 | 64)
                            && let Some((src, k)) =
                                match_rotate_idiom(func, &canon, &const_u128, ops[0], ops[1], bw)
                        {
                            rotl_folds.push((ii, src, res_ty, k));
                            continue;
                        }
                    }

                    // 3. Scoped Hash-Consing GVN（可交换操作数按值号排序规范化）。
                    if is_commutative(inst.opcode) && ops.len() == 2 && ops[0] > ops[1] {
                        ops.swap(0, 1);
                    }
                    let key = ExprKey {
                        opcode: inst.opcode,
                        result_ty: res_ty,
                        operands: ops,
                        immediates: inst.immediates.iter().copied().collect(),
                        flags: inst.flags.bits(),
                    };
                    if let Some(&existing) = expr_table.get(&key) {
                        let rep = resolve_canon(&canon, existing);
                        canon.insert(res, rep);
                        replacements.push((ii, res, rep));
                    } else {
                        expr_table.insert(key.clone(), res);
                        expr_log.push(key);
                    }
                }

                if let Some(ch) = children.get(block) {
                    for &c in ch.iter().rev() {
                        stack.push(Frame::Enter(c));
                    }
                }
            }
        }
    }

    let mut result = PassResult::default();
    for (ii, old_val, new_val) in replacements {
        let final_val = resolve_canon(&canon, new_val);
        if final_val != old_val {
            func.replace_all_uses(old_val, final_val);
            func.kill_inst(ii);
            result.changed = true;
            result.instructions_removed += 1;
            result.values_replaced += 1;
        }
    }
    for (ii, _res_val, res_ty, cval) in const_folds {
        let bw = int_bit_width(func, res_ty).unwrap_or(64);
        let cid = func.constants.intern_int(cval as i128, bw);
        let block = func.dfg.inst_data(ii).block;
        let c_inst = func.make_inst(
            Opcode::Iconst,
            block,
            smallvec::SmallVec::new(),
            smallvec::smallvec![Immediate::Const(cid)],
            &[res_ty],
            InstFlags::empty(),
        );
        let c_val = func.dfg.inst_data(c_inst).results[0];
        // `make_inst` 已将 c_inst 推入块尾，需先弹出再移到原指令 `ii` 之前，避免重复出现在 inst_order 中。
        let order = &mut func.dfg.block_mut(block).inst_order;
        if order.last() == Some(&c_inst) {
            order.pop();
        }
        if let Some(pos) = order.iter().position(|&x| x == ii) {
            order.insert(pos, c_inst);
        } else {
            order.push(c_inst);
        }
        func.replace_all_uses_and_kill(ii, &[c_val]);
        result.changed = true;
        result.instructions_added += 1;
        result.instructions_removed += 1;
    }
    for (ii, folded) in typed_const_folds {
        let Some((new_opcode, new_const_id)) = folded.into_encode(&mut func.constants) else {
            continue;
        };
        if !func.dfg.inst_data(ii).operands.is_empty() {
            func.use_lists.remove_inst(ii);
        }
        let inst = func.dfg.inst_mut(ii);
        inst.opcode = new_opcode;
        inst.operands.clear();
        inst.immediates = smallvec::smallvec![Immediate::Const(new_const_id)];
        result.changed = true;
    }
    for (ii, src, res_ty, shift_k, add_self) in mul_reductions {
        let final_src = resolve_canon(&canon, src);
        let bw = int_bit_width(func, res_ty).unwrap_or(64);
        let block = func.dfg.inst_data(ii).block;
        let cid = func.constants.intern_int(i128::from(shift_k), bw);
        let c_inst = func.make_inst(
            Opcode::Iconst,
            block,
            smallvec::SmallVec::new(),
            smallvec::smallvec![Immediate::Const(cid)],
            &[res_ty],
            InstFlags::empty(),
        );
        let c_val = func.dfg.inst_data(c_inst).results[0];
        let shl_inst = func.make_inst(
            Opcode::Ishl,
            block,
            smallvec::smallvec![final_src, c_val],
            smallvec::SmallVec::new(),
            &[res_ty],
            InstFlags::empty(),
        );
        let shl_val = func.dfg.inst_data(shl_inst).results[0];
        let mut inserted: smallvec::SmallVec<[Inst; 3]> = smallvec::smallvec![c_inst, shl_inst];
        let final_val = if add_self {
            let add_inst = func.make_inst(
                Opcode::Iadd,
                block,
                smallvec::smallvec![shl_val, final_src],
                smallvec::SmallVec::new(),
                &[res_ty],
                InstFlags::empty(),
            );
            inserted.push(add_inst);
            func.dfg.inst_data(add_inst).results[0]
        } else {
            shl_val
        };
        // `make_inst` 已将 `inserted` 依次追加到块尾，先从块尾剥离再精确插到原 `ii` 位置。
        let order = &mut func.dfg.block_mut(block).inst_order;
        let n_new = inserted.len();
        if order.len() >= n_new && &order[order.len() - n_new..] == inserted.as_slice() {
            order.truncate(order.len() - n_new);
        }
        if let Some(pos) = order.iter().position(|&x| x == ii) {
            for (offset, new_ii) in inserted.iter().enumerate() {
                order.insert(pos + offset, *new_ii);
            }
        } else {
            order.extend_from_slice(&inserted);
        }
        func.replace_all_uses_and_kill(ii, &[final_val]);
        result.changed = true;
        result.instructions_added += inserted.len();
        result.instructions_removed += 1;
    }
    for (ii, src, res_ty, k) in rotl_folds {
        let final_src = resolve_canon(&canon, src);
        let bw = int_bit_width(func, res_ty).unwrap_or(64);
        let block = func.dfg.inst_data(ii).block;
        let cid = func.constants.intern_int(i128::from(k), bw);
        let c_inst = func.make_inst(
            Opcode::Iconst,
            block,
            smallvec::SmallVec::new(),
            smallvec::smallvec![Immediate::Const(cid)],
            &[res_ty],
            InstFlags::empty(),
        );
        let c_val = func.dfg.inst_data(c_inst).results[0];
        let rot_inst = func.make_inst(
            Opcode::Rotl,
            block,
            smallvec::smallvec![final_src, c_val],
            smallvec::SmallVec::new(),
            &[res_ty],
            InstFlags::empty(),
        );
        let rot_val = func.dfg.inst_data(rot_inst).results[0];
        let inserted = [c_inst, rot_inst];
        let order = &mut func.dfg.block_mut(block).inst_order;
        if order.len() >= 2 && order[order.len() - 2..] == inserted {
            order.truncate(order.len() - 2);
        }
        if let Some(pos) = order.iter().position(|&x| x == ii) {
            order.insert(pos, c_inst);
            order.insert(pos + 1, rot_inst);
        } else {
            order.extend_from_slice(&inserted);
        }
        func.replace_all_uses_and_kill(ii, &[rot_val]);
        result.changed = true;
        result.instructions_added += 2;
        result.instructions_removed += 1;
    }
    // 4. 分支条件 Uextend/Sextend 穿透：`br (uextend/sextend x)` 等价于 `br x`（非零语义相同），
    //    使上游 `Icmp` 直达 `Branch`，解锁后端 `[lower.BrCmp]` 比较跳转融合并消去多余移位扩展。
    type BranchRewrite = (Block, Value, Block, Vec<Value>, Block, Vec<Value>);
    let branch_rewrites: Vec<BranchRewrite> = func
        .dfg
        .blocks()
        .filter_map(|(blk, _)| {
            let (cond, yes, yes_args, no, no_args) = func.dfg.term_branch(blk)?;
            let mut cur = resolve_canon(&canon, cond);
            let mut unwrapped = false;
            for _ in 0..4 {
                let Some(ValueDef::Inst(def_ii, 0)) = func.dfg.value_def(cur).copied() else {
                    break;
                };
                let def = func.dfg.inst_data(def_ii);
                if matches!(def.opcode, Opcode::Uextend | Opcode::Sextend)
                    && def.operands.len() == 1
                    && func
                        .dfg
                        .value_type(def.operands[0])
                        .is_some_and(|t| func.types.is_int(t))
                {
                    cur = resolve_canon(&canon, def.operands[0]);
                    unwrapped = true;
                } else {
                    break;
                }
            }
            (unwrapped && cur != cond)
                .then(|| (blk, cur, yes, yes_args.to_vec(), no, no_args.to_vec()))
        })
        .collect();
    for (blk, new_cond, yes, yes_args, no, no_args) in branch_rewrites {
        func.branch(blk, new_cond, yes, yes_args, no, no_args);
        result.changed = true;
        result.values_replaced += 1;
    }
    if result.changed {
        func.analysis_mut().invalidate();
    }
    Ok(result)
}

fn resolve_canon(canon: &SecondaryMap<Value, Value>, mut v: Value) -> Value {
    let mut guard = 0usize;
    while let Some(&next) = canon.get(v) {
        if next == v || guard > 64 {
            break;
        }
        v = next;
        guard += 1;
    }
    v
}

/// 识别 `(x << k) | (x >> (W - k))` 或其交换形式并返回 `(x, k)`（`0 < k < W`）。
fn match_rotate_idiom(
    func: &Function,
    canon: &SecondaryMap<Value, Value>,
    consts: &SecondaryMap<Value, u128>,
    lhs: Value,
    rhs: Value,
    bw: u32,
) -> Option<(Value, u32)> {
    let extract = |v: Value| -> Option<(Opcode, Value, u32)> {
        let ValueDef::Inst(ii, 0) = func.dfg.value_def(v).copied()? else {
            return None;
        };
        let d = func.dfg.inst_data(ii);
        if !matches!(d.opcode, Opcode::Ishl | Opcode::Ushr) || d.operands.len() != 2 {
            return None;
        }
        let src = resolve_canon(canon, d.operands[0]);
        let amt = resolve_canon(canon, d.operands[1]);
        let k = *consts.get(amt)?;
        let k = u32::try_from(k).ok()?;
        (k > 0 && k < bw).then_some((d.opcode, src, k))
    };
    let (op0, s0, k0) = extract(lhs)?;
    let (op1, s1, k1) = extract(rhs)?;
    if s0 != s1 || k0 + k1 != bw {
        return None;
    }
    match (op0, op1) {
        (Opcode::Ishl, Opcode::Ushr) => Some((s0, k0)),
        (Opcode::Ushr, Opcode::Ishl) => Some((s0, k1)),
        _ => None,
    }
}

enum Simplified {
    Value(Value),
    Constant(u128),
}

fn simplify_scalar(
    opcode: Opcode,
    ops: &[Value],
    imms: &[Immediate],
    bw: u32,
    mask: u128,
    consts: &SecondaryMap<Value, u128>,
    kb_map: &forge_ir::analysis::known_bits::KnownBitsMap,
) -> Option<Simplified> {
    let c0 = ops
        .first()
        .and_then(|&v| consts.get(v).copied())
        .map(|v| v & mask);
    let c1 = ops
        .get(1)
        .and_then(|&v| consts.get(v).copied())
        .map(|v| v & mask);
    match opcode {
        Opcode::Iadd if ops.len() == 2 => {
            if c1 == Some(0) {
                return Some(Simplified::Value(ops[0]));
            }
            if c0 == Some(0) {
                return Some(Simplified::Value(ops[1]));
            }
            if let (Some(a), Some(b)) = (c0, c1) {
                return Some(Simplified::Constant(a.wrapping_add(b) & mask));
            }
        }
        Opcode::Isub if ops.len() == 2 => {
            if c1 == Some(0) {
                return Some(Simplified::Value(ops[0]));
            }
            if ops[0] == ops[1] {
                return Some(Simplified::Constant(0));
            }
            if let (Some(a), Some(b)) = (c0, c1) {
                return Some(Simplified::Constant(a.wrapping_sub(b) & mask));
            }
        }
        Opcode::Imul if ops.len() == 2 => {
            if c0 == Some(0) || c1 == Some(0) {
                return Some(Simplified::Constant(0));
            }
            if c1 == Some(1) {
                return Some(Simplified::Value(ops[0]));
            }
            if c0 == Some(1) {
                return Some(Simplified::Value(ops[1]));
            }
            if let (Some(a), Some(b)) = (c0, c1) {
                return Some(Simplified::Constant(a.wrapping_mul(b) & mask));
            }
        }
        Opcode::Band if ops.len() == 2 => {
            if c0 == Some(0) || c1 == Some(0) {
                return Some(Simplified::Constant(0));
            }
            if ops[0] == ops[1] || c1 == Some(mask) {
                return Some(Simplified::Value(ops[0]));
            }
            if c0 == Some(mask) {
                return Some(Simplified::Value(ops[1]));
            }
            // KnownBits：若 c1 屏蔽掉的所有位在 ops[0] 中已经确定为 0，则 `ops[0] & c1 == ops[0]`。
            if let Some(m1) = c1 {
                let cleared = (!m1) & mask;
                let kb0 = kb_map.get(ops[0], bw);
                if (kb0.zero & cleared) == cleared {
                    return Some(Simplified::Value(ops[0]));
                }
            }
            if let Some(m0) = c0 {
                let cleared = (!m0) & mask;
                let kb1 = kb_map.get(ops[1], bw);
                if (kb1.zero & cleared) == cleared {
                    return Some(Simplified::Value(ops[1]));
                }
            }
        }
        Opcode::Bor if ops.len() == 2 => {
            if c0 == Some(mask) || c1 == Some(mask) {
                return Some(Simplified::Constant(mask));
            }
            if ops[0] == ops[1] || c1 == Some(0) {
                return Some(Simplified::Value(ops[0]));
            }
            if c0 == Some(0) {
                return Some(Simplified::Value(ops[1]));
            }
        }
        Opcode::Bxor if ops.len() == 2 => {
            if ops[0] == ops[1] {
                return Some(Simplified::Constant(0));
            }
            if c1 == Some(0) {
                return Some(Simplified::Value(ops[0]));
            }
            if c0 == Some(0) {
                return Some(Simplified::Value(ops[1]));
            }
        }
        Opcode::Ishl | Opcode::Ushr | Opcode::Sshr if ops.len() == 2 => {
            if c1 == Some(0) {
                return Some(Simplified::Value(ops[0]));
            }
            if c0 == Some(0) {
                return Some(Simplified::Constant(0));
            }
        }
        Opcode::Select if ops.len() == 3 => {
            if ops[1] == ops[2] {
                return Some(Simplified::Value(ops[1]));
            }
            if let Some(cond) = consts.get(ops[0]).copied() {
                return Some(Simplified::Value(if cond != 0 { ops[1] } else { ops[2] }));
            }
        }
        Opcode::Icmp if ops.len() == 2 && ops[0] == ops[1] => {
            if let Some(Immediate::IntCC(cc)) = imms.first() {
                let val = match cc {
                    IntCC::Eq | IntCC::Sle | IntCC::Sge | IntCC::Ule | IntCC::Uge => 1u128,
                    IntCC::Ne | IntCC::Slt | IntCC::Sgt | IntCC::Ult | IntCC::Ugt => 0u128,
                };
                return Some(Simplified::Constant(val));
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aegraph_eliminates_redundant_mask_and_forwards_disjoint_load() {
        let sig = FunctionSignature::new(&[(TypeId::I8, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("aegraph_combo", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let ext = fb.uextend(params[0], TypeId::I64);
        let mask = fb.const_int(0xff, TypeId::I64);
        let masked = fb.band(ext, mask); // KnownBits 可证明高 56 位已为 0，冗余掩码应消除
        let slot_a = fb.alloca(TypeId::I64, 1);
        let slot_b = fb.alloca(TypeId::I64, 1);
        let c99 = fb.const_int(99, TypeId::I64);
        fb.store(masked, slot_a);
        fb.store(c99, slot_b);
        let ld = fb.load(slot_a, TypeId::I64); // MemorySSA 跳过 store slot_b，直接转发 ext
        fb.ret(&[ld]);
        let mut func = fb.finish().unwrap();

        let res = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        // 返回值应直接归约为 ext，不再依赖 Band 与 Load。
        let term = func.dfg.block_terminator(entry).unwrap();
        let ret_vals = &func.dfg.inst_data(term).operands;
        assert_eq!(ret_vals[0], ext);
    }

    #[test]
    fn aegraph_strength_reduces_mul_by_three() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("mul3", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let three = fb.const_int(3, TypeId::I64);
        let prod = fb.imul(params[0], three);
        fb.ret(&[prod]);
        let mut func = fb.finish().unwrap();

        let res = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        let has_imul = func
            .dfg
            .block_opt(entry)
            .unwrap()
            .inst_order
            .iter()
            .any(|&ii| func.dfg.inst_data(ii).opcode == Opcode::Imul);
        assert!(!has_imul, "x * 3 应被强度削减为 (x << 1) + x");
    }

    #[test]
    fn aegraph_unwraps_uextend_on_branch_condition() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("br_uext", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let yes = fb.create_block();
        let no = fb.create_block();
        fb.switch_to_block(entry);
        let cmp = fb.icmp(IntCC::Ult, params[0], params[1]);
        let ext = fb.uextend(cmp, TypeId::I64);
        fb.branch(ext, yes, &[], no, &[]);
        fb.switch_to_block(yes);
        fb.ret(&[params[0]]);
        fb.switch_to_block(no);
        fb.ret(&[params[1]]);
        let mut func = fb.finish().unwrap();

        let res = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        let (cond, _, _, _, _) = func.dfg.term_branch(entry).unwrap();
        assert_eq!(cond, cmp, "Branch 条件应穿透 Uextend 直接指向 Icmp");
    }

    #[test]
    fn aegraph_collapses_ireduce_of_uextend_and_keeps_single_mul_reduction() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("ireduce_uext", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let yes = fb.create_block();
        let no = fb.create_block();
        fb.switch_to_block(entry);
        let three = fb.const_int(3, TypeId::I64);
        let prod = fb.imul(params[0], three);
        let cmp = fb.icmp(IntCC::Ult, prod, params[1]);
        let ext8 = fb.uextend(cmp, TypeId::I8);
        let red1 = fb.ireduce(ext8, TypeId::BOOL);
        fb.branch(red1, yes, &[], no, &[]);
        fb.switch_to_block(yes);
        fb.ret(&[prod]);
        fb.switch_to_block(no);
        fb.ret(&[params[1]]);
        let mut func = fb.finish().unwrap();

        let res = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        let (cond, _, _, _, _) = func.dfg.term_branch(entry).unwrap();
        assert_eq!(
            cond, cmp,
            "ireduce(uextend(icmp, i8), i1) 应直接归约为 icmp"
        );
        let shl_count = func
            .dfg
            .block_opt(entry)
            .unwrap()
            .inst_order
            .iter()
            .filter(|&&ii| func.dfg.inst_data(ii).opcode == Opcode::Ishl)
            .count();
        assert_eq!(
            shl_count, 1,
            "强度削减生成的 Ishl 在 inst_order 中只能出现一次"
        );
    }

    #[test]
    fn fstore_to_fload_forwarding_via_memory_ssa() {
        let sig = FunctionSignature::new(&[(TypeId::F64, "x")], &[TypeId::F64]);
        let mut fb = FunctionBuilder::new("aegraph_fstore_fload", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let next = fb.create_block();
        fb.switch_to_block(entry);
        let slot = fb.alloca(TypeId::F64, 1);
        fb.store(params[0], slot);
        fb.jump(next, &[]);
        fb.switch_to_block(next);
        let loaded = fb.load(slot, TypeId::F64);
        fb.ret(&[loaded]);
        let mut func = fb.finish().unwrap();

        let res = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        let term = func.dfg.block_terminator(next).unwrap();
        let ret_val = func.dfg.inst_data(term).operands[0];
        assert_eq!(ret_val, params[0], "跨块 Fstore→Fload 应直接转发原浮点值");
    }

    #[test]
    fn aegraph_recognizes_rotate_idiom() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("rotl_idiom", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let c9 = fb.const_int(9, TypeId::I64);
        let c55 = fb.const_int(55, TypeId::I64);
        let shl = fb.ishl(params[0], c9);
        let shr = fb.ushr(params[0], c55);
        let bor = fb.bor(shl, shr);
        fb.ret(&[bor]);
        let mut func = fb.finish().unwrap();

        let res = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        assert!(
            Verifier::with_ctx(func.types.clone()).verify(&func).is_ok(),
            "旋转习语折叠后必须通过 IR 校验"
        );
        assert!(
            func.dfg
                .block(entry)
                .inst_order
                .iter()
                .any(|&ii| func.dfg.inst_data(ii).opcode == Opcode::Rotl),
            "(x << 9) | (x >> 55) 应规范化为 Rotl(x, 9)"
        );
    }

    /// 从原 `cse.rs` 迁移：`icmp eq` 与 `icmp ne` 条件码不同，不可互相消除。
    #[test]
    fn aegraph_icmp_cond_distinct() {
        let sig =
            FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::BOOL]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_entry_block();
        b.switch_to_block(entry);
        let eq = b.icmp(IntCC::Eq, params[0], params[1]);
        let ne = b.icmp(IntCC::Ne, params[0], params[1]);
        let and = b.band(eq, ne);
        b.ret(&[and]);

        let mut func = b.finish().expect("build");
        let r = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(!r.changed, "icmp eq/ne 必须按条件码区分，不可互相消除");
    }

    /// 从原 `cse.rs` 迁移：多结果指令（SaddOverflow）不参与单结果 GVN/CSE。
    #[test]
    fn aegraph_multi_result_not_cse() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_entry_block();
        b.switch_to_block(entry);
        let (s1, _of1) = b.sadd_overflow(params[0], params[1]);
        let (s2, _of2) = b.sadd_overflow(params[0], params[1]);
        let sum = b.iadd(s1, s2);
        b.ret(&[sum]);

        let mut func = b.finish().expect("build");
        let r = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(!r.changed, "多结果指令不应被误消除");
    }

    /// 从原 `gvn.rs` 迁移：相邻 GEP 槽位的 store 不应阻断另一槽位的 load 复用。
    #[test]
    fn aegraph_load_reused_across_store_to_adjacent_gep_pointer() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, ep) = b.create_entry_block();
        let (body, bp) = b.create_block_with_tys(&[TypeId::PTR]);
        b.switch_to_block(entry);
        b.jump(body, &[ep[0]]);
        b.switch_to_block(body);
        let q = bp[0];
        let eight = b.const_int(8i64, TypeId::I64);
        let q8 = b.gep(q, &[eight], TypeId::I8);
        let v1 = b.load(q, TypeId::I64);
        let v2 = b.load(q8, TypeId::I64);
        b.store(v1, q);
        let v3 = b.load(q8, TypeId::I64);
        let sum = b.iadd(v2, v3);
        b.ret(&[sum]);
        let mut func = b.finish().unwrap();
        let r = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(r.changed);
        assert_eq!(
            func.dfg.value_type(v3),
            Some(TypeId::VOID),
            "相邻 8B 槽位写入后 load 应复用 v2"
        );
        Verifier::with_ctx(func.types.clone())
            .verify(&func)
            .unwrap();
    }

    /// 从原 `gvn.rs` 迁移：跨块重复常量驱动的 GEP 应被 GVN 消重。
    #[test]
    fn aegraph_cse_gep_across_blocks_with_duplicate_constants() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::PTR]);
        let mut b = FunctionBuilder::new("gep_cse", TypeContext::new(), sig);
        let (entry, ep) = b.create_entry_block();
        let (b1, _) = b.create_block_with_tys(&[]);
        let (b2, _) = b.create_block_with_tys(&[]);
        b.switch_to_block(entry);
        b.jump(b1, &[]);
        b.switch_to_block(b1);
        let c1 = b.const_int(8i64, TypeId::I64);
        let _g1 = b.gep(ep[0], &[c1], TypeId::I8);
        b.jump(b2, &[]);
        b.switch_to_block(b2);
        let c2 = b.const_int(8i64, TypeId::I64);
        let g2 = b.gep(ep[0], &[c2], TypeId::I8);
        b.ret(&[g2]);
        let mut f = b.finish().unwrap();
        let r = AeGraphPass::new().run_on_function(&mut f).unwrap();
        assert!(r.changed);
        assert_eq!(
            f.dfg.value_type(g2),
            Some(TypeId::VOID),
            "跨块等值常量 GEP 应被消重"
        );
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    /// 从已删除的 `ind_var_simplify.rs` 迁移：循环归纳变量的 `imul(iv, 1)` 与 `iadd(iv, 0)`
    /// 恒等式由 `AeGraphPass` 直接消除。
    #[test]
    fn aegraph_eliminates_loop_iv_identities() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("iv_identities", TypeContext::new(), sig);
        let entry = b.create_block();
        let (header, header_params) = b.create_block_with_tys(&[TypeId::I32]);
        let body = b.create_block();
        let exit = b.create_block();

        b.switch_to_block(entry);
        let zero = b.constant(0i32);
        b.jump(header, &[zero]);

        b.switch_to_block(header);
        let iv = header_params[0];
        let ten = b.constant(10i32);
        let cmp = b.icmp(IntCC::Slt, iv, ten);
        b.branch(cmp, body, &[], exit, &[]);

        b.switch_to_block(body);
        let one = b.constant(1i32);
        let zero_b = b.constant(0i32);
        let scaled = b.imul(iv, one);
        let added = b.iadd(scaled, zero_b);
        let next_iv = b.iadd(iv, one);
        b.jump(header, &[next_iv]);

        b.switch_to_block(exit);
        b.ret(&[added]);

        let mut func = b.finish().unwrap();
        let r = AeGraphPass::new().run_on_function(&mut func).unwrap();
        assert!(r.changed);
        assert_eq!(func.dfg.term_return_values(exit), Some(&[iv][..]));
        Verifier::with_ctx(func.types.clone())
            .verify(&func)
            .unwrap();
    }
}
