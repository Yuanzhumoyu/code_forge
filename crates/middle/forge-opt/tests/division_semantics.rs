//! 固定位宽的除法契约；常量池的负数规范形不能变成无符号绝对值。
use forge_ir::*;
use forge_opt::{ConstValue, scalar::const_fold::fold_opcode};

#[test]
fn division_builders_do_not_mark_defined_inputs_as_undefined() {
    let mut b = FunctionBuilder::new(
        "division_flags",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I8; 4]),
    );
    b.create_entry_block();
    let value = b.constant(i8::MIN);
    let zero = b.constant(0i8);
    let results = [
        b.udiv(value, zero),
        b.sdiv(value, zero),
        b.urem(value, zero),
        b.srem(value, zero),
    ];
    b.ret(&results);
    let f = b.finish().unwrap();
    for v in results {
        let (_, inst) = f.dfg.insts().find(|(_, d)| d.results.contains(&v)).unwrap();
        assert!(!inst.opcode.may_ub());
        assert!(!inst.flags.contains(InstFlags::MAY_UB));
    }
}

#[test]
fn algebraic_pass_preserves_zero_divided_by_unknown() {
    use forge_opt::{OptimizationPass, advanced::algebraic::EGraphPass};
    for op in [Opcode::Udiv, Opcode::Sdiv] {
        let mut b = FunctionBuilder::new(
            "zero_div",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "divisor")], &[TypeId::I64]),
        );
        let (_, p) = b.create_entry_block();
        let zero = b.constant(0i64);
        let result = b.emit1(op, vec![zero, p[0]], vec![], TypeId::I64, InstFlags::NONE);
        b.ret(&[result]);
        let mut f = b.finish().unwrap();
        EGraphPass::new().run_on_function(&mut f).unwrap();
        assert!(
            f.dfg.insts().any(|(_, d)| d.opcode == op),
            "zero/unknown cannot be constant: zero/zero is all ones"
        );
    }
}

#[test]
fn integer_division_is_total_and_uses_operand_bits() {
    for (ty, bits) in [
        (TypeId::BOOL, 1),
        (TypeId::I8, 8),
        (TypeId::I16, 16),
        (TypeId::I32, 32),
        (TypeId::I64, 64),
        (TypeId::I128, 128),
    ] {
        let mask = u128::MAX >> (128 - bits);
        for a in [0, 1, mask, 1u128 << (bits - 1), mask >> 1] {
            for b in [0, 1, 3 & mask, mask, 1u128 << (bits - 1)] {
                let sign = |v: u128| ((v << (128 - bits)) as i128) >> (128 - bits);
                for (op, expected) in [
                    (Opcode::Udiv, a.checked_div(b).unwrap_or(mask)),
                    (Opcode::Urem, a.checked_rem(b).unwrap_or(a)),
                    (
                        Opcode::Sdiv,
                        if b == 0 {
                            mask
                        } else {
                            sign(a).wrapping_div(sign(b)) as u128 & mask
                        },
                    ),
                    (
                        Opcode::Srem,
                        if b == 0 {
                            a
                        } else {
                            sign(a).wrapping_rem(sign(b)) as u128 & mask
                        },
                    ),
                ] {
                    let actual = fold_opcode(
                        &op,
                        &[
                            ConstValue::Int(Big::from_i128(sign(a)), ty),
                            ConstValue::Int(Big::from_i128(sign(b)), ty),
                        ],
                        &[],
                        ty,
                    )
                    .unwrap()
                    .unwrap();
                    assert_eq!(
                        actual.as_int().unwrap().0.trunc_to_u128() & mask,
                        expected,
                        "{ty:?} {op:?} a={a:x} b={b:x}"
                    );
                }
            }
        }
    }
}
