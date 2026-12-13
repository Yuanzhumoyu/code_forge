//! 标量窥孔：布尔比较反转合并、乘常量强度削减。
//!
//! 内联/标量化之后常见的两条链：
//! 1. `icmp eq (icmp cc a, b), false`（bool 取反）——生成两遍 `xor+cmp+setcc`；
//!    直接改写成反转谓词的单个 `icmp`（或恒等时 `Copy`，交给 copy-prop 消除）。
//! 2. `imul x, 2^k`——x86 需要先把常量装入寄存器再乘法；改写成 `ishl x, k`
//!    走立即数移位（少一条常量搬运与一个活跃寄存器）。

use crate::{OptimizationPass, PassResult};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

#[derive(Default)]
pub struct PeepholePass;

impl PeepholePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for PeepholePass {
    fn name(&self) -> &'static str {
        "peephole"
    }

    fn description(&self) -> &'static str {
        "Scalar peepholes: invert icmp of bool icmp; strength-reduce imul by power of two"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        run_peephole(func)
    }
}

fn int_constants(func: &Function) -> SecondaryMap<Value, i64> {
    let mut map = SecondaryMap::new();
    for (_, inst) in func.dfg.insts() {
        if inst.opcode != Opcode::Iconst {
            continue;
        }
        let Some(&result) = inst.results.first() else {
            continue;
        };
        let Some(cid) = inst.immediates.first().and_then(|i| i.as_const()) else {
            continue;
        };
        if let Some(value) = func.constants.as_i64(cid) {
            map.insert(result, value);
        }
    }
    map
}

fn inverted(cc: IntCC) -> IntCC {
    match cc {
        IntCC::Eq => IntCC::Ne,
        IntCC::Ne => IntCC::Eq,
        IntCC::Slt => IntCC::Sge,
        IntCC::Sge => IntCC::Slt,
        IntCC::Sgt => IntCC::Sle,
        IntCC::Sle => IntCC::Sgt,
        IntCC::Ult => IntCC::Uge,
        IntCC::Uge => IntCC::Ult,
        IntCC::Ugt => IntCC::Ule,
        IntCC::Ule => IntCC::Ugt,
    }
}

/// 在当前指令之前插入一个同块常量，返回其 SSA 值。
fn insert_const_before(
    func: &mut Function,
    block: Block,
    before: Inst,
    value: i128,
    width: u32,
    ty: TypeId,
) -> Option<Value> {
    let cid = func.constants.intern_int(value, width);
    let inst = func.make_inst(
        Opcode::Iconst,
        block,
        smallvec::SmallVec::new(),
        smallvec::smallvec![Immediate::Const(cid)],
        &[ty],
        InstFlags::NONE,
    );
    let shift_value = func.dfg.inst_data(inst).results[0];
    let order = &mut func.dfg.block_mut(block).inst_order;
    let pos = order.iter().position(|&i| i == before)?;
    let last = order.pop()?;
    order.insert(pos, last);
    Some(shift_value)
}

pub fn run_peephole(func: &mut Function) -> Result<PassResult, IrError> {
    let consts = int_constants(func);
    let mut result = PassResult::default();
    let count = func.dfg.block_count();
    for bi in 0..count {
        let block = Block::new(bi as u32);
        let ids = func.dfg.block(block).inst_order.clone();
        for id in ids {
            let mut inst = func.dfg.inst_data(id).clone();
            // 交换律运算把常量移到操作数 1：后端 lowering 的立即数折叠只看右操作数，
            // 这样 `add 8, x` 与 `add x, 8` 都能走单条立即数编码。
            if matches!(
                inst.opcode,
                Opcode::Iadd | Opcode::Band | Opcode::Bor | Opcode::Bxor | Opcode::Imul
            ) && inst.operands.len() == 2
                && consts.contains_key(inst.operands[0])
                && !consts.contains_key(inst.operands[1])
            {
                {
                    let data = func.dfg.inst_mut(id);
                    data.operands.swap(0, 1);
                }
                inst.operands.swap(0, 1);
                func.refresh_inst_uses(id);
                result.changed = true;
            }
            // 两地址 ISA 偏好右操作数为本块内短生命周期值：把跨块/块参数
            // 左操作数与同块定义的非立即数右操作数交换（`mov out, lhs; op` 的
            // lhs 若随后死亡，分配器可与 out 合并消除复制）。Uextend/Sextend
            // 右侧保留给比较进位/借位树模式；常量已规范到右侧。
            if matches!(
                inst.opcode,
                Opcode::Iadd | Opcode::Band | Opcode::Bor | Opcode::Bxor | Opcode::Imul
            ) && inst.operands.len() == 2
                && !consts.contains_key(inst.operands[0])
                && !consts.contains_key(inst.operands[1])
            {
                let lhs = inst.operands[0];
                let rhs = inst.operands[1];
                let lhs_outside = match func.dfg.value_def(lhs).copied() {
                    Some(ValueDef::Param(_, _)) => true,
                    Some(ValueDef::Inst(ii, _)) => func.dfg.inst_data(ii).block != block,
                    _ => false,
                };
                let rhs_short = matches!(
                    func.dfg.value_def(rhs).copied(),
                    Some(ValueDef::Inst(ii, _))
                        if func.dfg.inst_data(ii).block == block
                            && !matches!(
                                func.dfg.inst_data(ii).opcode,
                                Opcode::Iconst
                                    | Opcode::Uextend
                                    | Opcode::Sextend
                            )
                );
                if lhs_outside && rhs_short {
                    {
                        let data = func.dfg.inst_mut(id);
                        data.operands.swap(0, 1);
                    }
                    inst.operands.swap(0, 1);
                    func.refresh_inst_uses(id);
                    result.changed = true;
                }
            }
            // 比较常量规范到右：`iconst OP x` → `x inv(OP) iconst`（EQ/NE 只交换），
            // 使后端立即数比较规则（右操作数池常量）可以命中。
            if inst.opcode == Opcode::Icmp
                && inst.operands.len() == 2
                && consts.contains_key(inst.operands[0])
                && !consts.contains_key(inst.operands[1])
            {
                {
                    let data = func.dfg.inst_mut(id);
                    data.operands.swap(0, 1);
                    if let Some(Immediate::IntCC(cc)) = data.immediates.first_mut()
                        && !matches!(*cc, IntCC::Eq | IntCC::Ne)
                    {
                        *cc = cc.swap_operands();
                    }
                }
                inst.operands.swap(0, 1);
                if let Some(Immediate::IntCC(cc)) = inst.immediates.first_mut()
                    && !matches!(*cc, IntCC::Eq | IntCC::Ne)
                {
                    *cc = cc.swap_operands();
                }
                func.refresh_inst_uses(id);
                result.changed = true;
            }
            match inst.opcode {
                Opcode::Icmp if inst.results.len() == 1 => {
                    if func.dfg.value_type(inst.results[0]) != Some(TypeId::BOOL) {
                        continue;
                    }
                    let Some(outer_cc) = inst.immediates.iter().find_map(|i| i.as_int_cc()) else {
                        continue;
                    };
                    if !matches!(outer_cc, IntCC::Eq | IntCC::Ne) || inst.operands.len() != 2 {
                        continue;
                    }
                    let [a, b] = [inst.operands[0], inst.operands[1]];
                    let (inner_value, bool_const) =
                        match (consts.get(a).copied(), consts.get(b).copied()) {
                            (None, Some(c)) if matches!(c, 0 | 1) => (a, c),
                            (Some(c), None) if matches!(c, 0 | 1) => (b, c),
                            _ => continue,
                        };
                    if func.dfg.value_type(inner_value) != Some(TypeId::BOOL) {
                        continue;
                    }
                    let Some(&ValueDef::Inst(inner_id, 0)) = func.dfg.value_def(inner_value) else {
                        continue;
                    };
                    let inner = func.dfg.inst_data(inner_id).clone();
                    if inner.opcode != Opcode::Icmp || inner.operands.len() != 2 {
                        continue;
                    }
                    let Some(inner_cc) = inner.immediates.iter().find_map(|i| i.as_int_cc()) else {
                        continue;
                    };
                    // Eq/Ne 与 0/1 比较：Ne 比 true 或 Eq 比 false 为取反。
                    let negate = (outer_cc == IntCC::Ne) == (bool_const == 1);
                    if negate {
                        {
                            let data = func.dfg.inst_mut(id);
                            data.operands.clear();
                            data.operands.extend(inner.operands.iter().copied());
                            data.immediates.clear();
                            data.immediates.push(Immediate::IntCC(inverted(inner_cc)));
                        }
                        func.refresh_inst_uses(id);
                    } else {
                        {
                            let data = func.dfg.inst_mut(id);
                            data.opcode = Opcode::Copy;
                            data.operands.clear();
                            data.operands.push(inner_value);
                            data.immediates.clear();
                        }
                        func.refresh_inst_uses(id);
                    }
                    result.changed = true;
                }
                Opcode::Imul => {
                    let [a, b] = match inst.operands.as_slice() {
                        [a, b] => [*a, *b],
                        _ => continue,
                    };
                    let (var, factor) = match (consts.get(a).copied(), consts.get(b).copied()) {
                        (None, Some(c)) => (a, c),
                        (Some(c), None) => (b, c),
                        _ => continue,
                    };
                    if factor <= 0 || !(factor as u64).is_power_of_two() {
                        continue;
                    }
                    let Some(ty) = func.dfg.value_type(var) else {
                        continue;
                    };
                    let width = func.types.borrow().scalar_bits(ty).unwrap_or(64).max(1);
                    let shift = factor.trailing_zeros();
                    if shift >= width {
                        continue;
                    }
                    let Some(shift_value) =
                        insert_const_before(func, block, id, i128::from(shift), width, ty)
                    else {
                        continue;
                    };
                    result.instructions_added += 1;
                    {
                        let data = func.dfg.inst_mut(id);
                        data.opcode = Opcode::Ishl;
                        data.operands.clear();
                        data.operands.push(var);
                        data.operands.push(shift_value);
                        data.immediates.clear();
                    }
                    func.refresh_inst_uses(id);
                    result.changed = true;
                }
                Opcode::Udiv | Opcode::Urem => {
                    let [a, b] = match inst.operands.as_slice() {
                        [a, b] => [*a, *b],
                        _ => continue,
                    };
                    let (var, divisor) = match (consts.get(a).copied(), consts.get(b).copied()) {
                        (None, Some(c)) => (a, c),
                        (Some(c), None) => (b, c),
                        _ => continue,
                    };
                    if divisor <= 0 || !(divisor as u64).is_power_of_two() {
                        continue;
                    }
                    let Some(ty) = func.dfg.value_type(var) else {
                        continue;
                    };
                    let width = func.types.borrow().scalar_bits(ty).unwrap_or(64).max(1);
                    let shift = divisor.trailing_zeros();
                    if shift >= width {
                        continue;
                    }
                    if divisor == 1 && inst.opcode == Opcode::Udiv {
                        let data = func.dfg.inst_mut(id);
                        data.opcode = Opcode::Copy;
                        data.operands.clear();
                        data.operands.push(var);
                        data.immediates.clear();
                    } else if divisor == 1 {
                        // x % 1 == 0：用 band 0 占位，保持结果类型不变。
                        let Some(zero_value) = insert_const_before(func, block, id, 0, width, ty)
                        else {
                            continue;
                        };
                        result.instructions_added += 1;
                        let data = func.dfg.inst_mut(id);
                        data.opcode = Opcode::Band;
                        data.operands.clear();
                        data.operands.push(var);
                        data.operands.push(zero_value);
                        data.immediates.clear();
                    } else if inst.opcode == Opcode::Udiv {
                        let Some(count) =
                            insert_const_before(func, block, id, i128::from(shift), width, ty)
                        else {
                            continue;
                        };
                        result.instructions_added += 1;
                        let data = func.dfg.inst_mut(id);
                        data.opcode = Opcode::Ushr;
                        data.operands.clear();
                        data.operands.push(var);
                        data.operands.push(count);
                        data.immediates.clear();
                    } else {
                        let mask = i128::from(divisor as u64 - 1);
                        let Some(mask_value) =
                            insert_const_before(func, block, id, mask, width, ty)
                        else {
                            continue;
                        };
                        result.instructions_added += 1;
                        let data = func.dfg.inst_mut(id);
                        data.opcode = Opcode::Band;
                        data.operands.clear();
                        data.operands.push(var);
                        data.operands.push(mask_value);
                        data.immediates.clear();
                    }
                    func.refresh_inst_uses(id);
                    result.changed = true;
                }
                _ => {}
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OptimizationPass;

    #[test]
    fn invert_bool_icmp_rewrites_predicate() {
        let sig =
            FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::BOOL]);
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, args) = b.create_entry_block();
        b.switch_to_block(entry);
        let lt = b.icmp(IntCC::Ult, args[0], args[1]);
        let zero = b.const_int(0, TypeId::BOOL);
        let not_lt = b.icmp(IntCC::Eq, lt, zero);
        b.ret(&[not_lt]);
        let mut f = b.finish().unwrap();
        let r = PeepholePass::new().run_on_function(&mut f).unwrap();
        assert!(r.changed);
        let ret = f.dfg.term_return_values(entry).unwrap()[0];
        let ValueDef::Inst(id, _) = f.dfg.value_data(ret).def else {
            panic!("expected inst");
        };
        let inst = f.dfg.inst_data(id);
        assert_eq!(inst.opcode, Opcode::Icmp);
        assert_eq!(
            inst.immediates.iter().find_map(|i| i.as_int_cc()),
            Some(IntCC::Uge)
        );
    }

    #[test]
    fn imul_by_power_of_two_becomes_shift() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, args) = b.create_entry_block();
        b.switch_to_block(entry);
        let eight = b.const_int(8, TypeId::I64);
        let prod = b.imul(args[0], eight);
        b.ret(&[prod]);
        let mut f = b.finish().unwrap();
        let r = PeepholePass::new().run_on_function(&mut f).unwrap();
        assert!(r.changed);
        let ret = f.dfg.term_return_values(entry).unwrap()[0];
        let ValueDef::Inst(id, _) = f.dfg.value_data(ret).def else {
            panic!("expected inst");
        };
        assert_eq!(f.dfg.inst_data(id).opcode, Opcode::Ishl);
    }

    #[test]
    fn udiv_by_power_of_two_becomes_shift() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, args) = b.create_entry_block();
        b.switch_to_block(entry);
        let eight = b.const_int(8, TypeId::I64);
        let q = b.udiv(args[0], eight);
        b.ret(&[q]);
        let mut f = b.finish().unwrap();
        let r = PeepholePass::new().run_on_function(&mut f).unwrap();
        assert!(r.changed);
        let ret = f.dfg.term_return_values(entry).unwrap()[0];
        let ValueDef::Inst(id, _) = f.dfg.value_data(ret).def else {
            panic!("expected inst");
        };
        assert_eq!(f.dfg.inst_data(id).opcode, Opcode::Ushr);
    }

    #[test]
    fn urem_by_power_of_two_becomes_mask() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, args) = b.create_entry_block();
        b.switch_to_block(entry);
        let eight = b.const_int(8, TypeId::I64);
        let r = b.urem(args[0], eight);
        b.ret(&[r]);
        let mut f = b.finish().unwrap();
        let out = PeepholePass::new().run_on_function(&mut f).unwrap();
        assert!(out.changed);
        let ret = f.dfg.term_return_values(entry).unwrap()[0];
        let ValueDef::Inst(id, _) = f.dfg.value_data(ret).def else {
            panic!("expected inst");
        };
        assert_eq!(f.dfg.inst_data(id).opcode, Opcode::Band);
    }

    #[test]
    fn icmp_constant_on_left_swaps_and_mirrors_condition() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::BOOL]);
        let mut b = FunctionBuilder::new("swap_cmp", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let five = b.const_int(5i64, TypeId::I64);
        let c = b.icmp(IntCC::Ult, five, p[0]);
        b.ret(&[c]);
        let mut f = b.finish().unwrap();
        let r = run_peephole(&mut f).unwrap();
        assert!(r.changed);
        let ValueDef::Inst(ii, 0) = f.dfg.value_def(c).copied().unwrap() else {
            panic!("icmp value must be instruction result");
        };
        let inst = f.dfg.inst_data(ii);
        assert_eq!(inst.operands[0], p[0]);
        assert_eq!(inst.operands[1], five);
        assert!(matches!(
            inst.immediates.first(),
            Some(Immediate::IntCC(IntCC::Ugt))
        ));
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
