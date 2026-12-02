//! 六种检查算术：模型计算肢独立于指针宽度，比较完整结果与独立大整数溢出标志。
use super::*;
use std::collections::HashMap;
#[path = "../../../../tests/fixtures/checked_arithmetic.rs"]
pub(crate) mod fixtures;

fn check(bits: u32, w: u32, endian: Endianness, op: Opcode) {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "checked",
        types,
        FunctionSignature::new(
            &[
                (TypeId::PTR, "a"),
                (TypeId::PTR, "b"),
                (TypeId::PTR, "out"),
                (TypeId::PTR, "flag"),
            ],
            &[],
        ),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (4, 4));
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let a = b.load(p[0], ty);
    let c = b.load(p[1], ty);
    let (value, flag) = match op {
        Opcode::UaddOverflow => b.uadd_overflow(a, c),
        Opcode::UsubOverflow => b.usub_overflow(a, c),
        Opcode::UmulOverflow => b.umul_overflow(a, c),
        Opcode::SaddOverflow => b.sadd_overflow(a, c),
        Opcode::SsubOverflow => b.ssub_overflow(a, c),
        Opcode::SmulOverflow => b.smul_overflow(a, c),
        _ => unreachable!(),
    };
    b.store(value, p[2]);
    b.store(flag, p[3]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    let location = forge_ir::analysis::debug_info::SourceLocation::new("checked.rs", 17, 3);
    let original: Vec<_> = f.dfg.insts().map(|(id, _)| id).collect();
    for id in original {
        f.dfg.inst_mut(id).loc = Some(location.clone());
    }
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(split(&mut f, w).unwrap().total(), 0, "检查算术展开必须幂等");
    for (_, inst) in f.dfg.insts().filter(|(_, i)| !i.is_tombstone()) {
        assert_eq!(inst.loc.as_ref(), Some(&location));
        assert!(!is_checked(inst.opcode));
        for value in inst.results.iter().chain(&inst.operands) {
            let store = f.types.borrow();
            let ty = f.dfg.value_type(*value).unwrap();
            assert!(!store.is_int(ty) || store.scalar_bits(ty).unwrap() <= w);
        }
    }
    for (case, (a, b)) in fixtures::cases(bits).into_iter().enumerate() {
        let (expected, flag) = fixtures::expected(&a, &b, bits, op);
        let size = expected.len();
        let offset = |i| {
            if endian == Endianness::Little {
                i
            } else {
                size - i - 1
            }
        };
        let mut memory = HashMap::from([(0x7000, 0xcc)]);
        for (base, bytes) in [
            (0x1000, fixtures::bytes(&a, bits)),
            (0x3000, fixtures::bytes(&b, bits)),
            (0x5000, vec![0xcc; size]),
        ] {
            for (i, byte) in bytes.into_iter().enumerate() {
                memory.insert(base + offset(i) as u64, byte);
            }
        }
        super::conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000, 0x5000, 0x7000]);
        let actual: Vec<_> = (0..size)
            .map(|i| memory[&(0x5000 + offset(i) as u64)])
            .collect();
        assert_eq!(
            actual, expected,
            "W={w} i{bits} {op:?} {endian:?} case={case} result"
        );
        assert_eq!(
            memory[&0x7000],
            u8::from(flag),
            "W={w} i{bits} {op:?} {endian:?} case={case} flag"
        );
    }
}

#[test]
fn checked_arithmetic_across_widths_and_endian() {
    for w in [8, 16, 32, 64] {
        for bits in [1, 3, 7, 8, 16, 32, 64, 65, 127, 128, 191, 257] {
            for endian in [Endianness::Little, Endianness::Big] {
                for op in fixtures::OPS {
                    check(bits, w, endian, op);
                }
            }
        }
    }
}

#[test]
fn checked_multiply_does_not_halve_the_wide_integer_limit() {
    // 精确乘积超过 4096 位仍只生成原生肢，不创建会撞到输入位宽上限的 i4098。
    for op in [Opcode::UmulOverflow, Opcode::SmulOverflow] {
        check(2049, 64, Endianness::Little, op);
    }
}

#[test]
fn native_width_checked_constants_trigger_legalization_without_parameters() {
    let machine = crate::arch::x86::TargetMachine::new();
    for op in fixtures::OPS {
        let mut b = FunctionBuilder::new(
            "checked_constant",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::BOOL]),
        );
        b.create_entry_block();
        let a = b.const_int(-1, TypeId::I64);
        let c = b.const_int(7, TypeId::I64);
        let (_, flag) = match op {
            Opcode::UaddOverflow => b.uadd_overflow(a, c),
            Opcode::UsubOverflow => b.usub_overflow(a, c),
            Opcode::UmulOverflow => b.umul_overflow(a, c),
            Opcode::SaddOverflow => b.sadd_overflow(a, c),
            Opcode::SsubOverflow => b.ssub_overflow(a, c),
            Opcode::SmulOverflow => b.smul_overflow(a, c),
            _ => unreachable!(),
        };
        b.ret(&[flag]);
        let mut f = b.finish().unwrap();
        assert!(super::super::needs_scalar_legalize(&machine, &f));
        assert!(split(&mut f, 64).unwrap().total() > 0);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
