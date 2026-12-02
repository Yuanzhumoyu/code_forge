//! 常量折叠必须与 IR 的越界定值语义一致，计数类型独立于源值。
use forge_ir::*;
use forge_opt::{ConstValue, scalar::const_fold::fold_opcode};
#[test]
fn shifts_saturate_counts_and_rotations_reduce_them() {
    for (ty, bits) in [
        (TypeId::BOOL, 1u32),
        (TypeId::I8, 8),
        (TypeId::I16, 16),
        (TypeId::I32, 32),
        (TypeId::I64, 64),
        (TypeId::I128, 128),
    ] {
        let mask = u128::MAX >> (128 - bits);
        for x in [0, 1, mask, 1u128 << (bits - 1)] {
            for n in [0, 1, bits - 1, bits, bits + 1, 255, 256, 1 << 31, u32::MAX] {
                for op in [
                    Opcode::Ishl,
                    Opcode::Ushr,
                    Opcode::Sshr,
                    Opcode::Rotl,
                    Opcode::Rotr,
                ] {
                    let amount = n % bits;
                    let expected = match op {
                        Opcode::Ishl => {
                            if n >= bits {
                                0
                            } else {
                                x << n
                            }
                        }
                        Opcode::Ushr => {
                            if n >= bits {
                                0
                            } else {
                                x >> n
                            }
                        }
                        Opcode::Sshr => {
                            let signed = ((x << (128 - bits)) as i128) >> (128 - bits);
                            (signed >> n.min(bits - 1)) as u128
                        }
                        Opcode::Rotl => {
                            if amount == 0 {
                                x
                            } else {
                                (x << amount) | (x >> (bits - amount))
                            }
                        }
                        Opcode::Rotr => {
                            if amount == 0 {
                                x
                            } else {
                                (x >> amount) | (x << (bits - amount))
                            }
                        }
                        _ => unreachable!(),
                    } & mask;
                    let value = fold_opcode(
                        &op,
                        &[
                            ConstValue::Int(Big::from_u128(x), ty),
                            // 常量池按原类型符号扩展；最高位置位的计数仍按无符号解释。
                            ConstValue::Int(Big::from_i64(i64::from(n as i32)), TypeId::I32),
                        ],
                        &[],
                        ty,
                    )
                    .unwrap()
                    .unwrap();
                    assert_eq!(
                        value.as_int().unwrap().0.trunc_to_u128() & mask,
                        expected,
                        "{ty:?} {op:?} x={x:x} n={n}"
                    );
                }
            }
        }
    }
}
