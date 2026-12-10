//! 所有条件码共享一个源对象，独立核对每个结果；窄计算肢和端序分别变化。
use super::*;
use std::collections::HashMap;

#[path = "../../../../tests/fixtures/integer_comparison.rs"]
mod fixtures;

fn build(bits: u32, endian: Endianness) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "compare",
        types,
        FunctionSignature::new(
            &[(TypeId::PTR, "a"), (TypeId::PTR, "b"), (TypeId::PTR, "out")],
            &[],
        ),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (4, 4));
    b.set_data_layout(layout);
    b.set_current_loc(Some(forge_ir::analysis::debug_info::SourceLocation::new(
        "compare.rs",
        12,
        3,
    )));
    let (_, p) = b.create_entry_block();
    let a = b.load(p[0], ty);
    let c = b.load(p[1], ty);
    for (i, cc) in fixtures::CONDITIONS.into_iter().enumerate() {
        let result = b.icmp(cc, a, c);
        let result = b.uextend(result, TypeId::I8);
        let offset = b.const_int(i as i64, TypeId::PTR);
        let dest = b.iadd(p[2], offset);
        b.store(result, dest);
    }
    b.ret(&[]);
    b.finish().unwrap()
}

fn execute_cases(f: &Function, bits: u32, context: &str) {
    let endian = f.types.borrow().data_layout.endianness;
    for (a, b) in fixtures::cases(bits) {
        let mut memory = HashMap::new();
        for (base, bytes) in [(0x1000, &a), (0x3000, &b)] {
            for (i, &byte) in bytes.iter().enumerate() {
                let offset = if endian == Endianness::Little {
                    i
                } else {
                    bytes.len() - i - 1
                };
                memory.insert(base + offset as u64, byte);
            }
        }
        for i in 0..11 {
            memory.insert(0x5000 + i, 0xcc);
        }
        conversion_tests::execute(f, &mut memory, &[0x1000, 0x3000, 0x5000]);
        for (i, cc) in fixtures::CONDITIONS.into_iter().enumerate() {
            assert_eq!(
                memory[&(0x5000 + i as u64)],
                u8::from(fixtures::expected(&a, &b, bits, cc)),
                "{context} i{bits} {endian:?} {cc:?}: {a:x?} / {b:x?}"
            );
        }
        assert_eq!(memory[&0x500a], 0xcc, "比较结果不得覆盖邻接字节");
    }
}

#[test]
fn comparisons_with_short_top_limbs() {
    for w in [8, 16, 32, 64] {
        for bits in [w + 1, 2 * w - 1, 2 * w, 3 * w - 1, 4 * w + 1] {
            for endian in [Endianness::Little, Endianness::Big] {
                let mut f = build(bits, endian);
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                split(&mut f, w).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                assert_eq!(split(&mut f, w).unwrap().total(), 0);
                execute_cases(&f, bits, &format!("W={w}"));
                assert!(
                    f.dfg
                        .insts()
                        .filter(|(_, i)| !i.is_tombstone())
                        .all(|(_, i)| i.loc.is_some())
                );
            }
        }
    }
}

#[test]
fn comparisons_promote_using_the_predicate_sign() {
    let machine = crate::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    let mut ctx = LegalizeCtx::new(&machine, &registry, "win64".into(), Default::default());
    for bits in [3, 7, 9, 15, 17, 31, 33, 63, 1] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut f = build(bits, endian);
            super::super::int_width::IntWidthPass
                .run(&mut f, &mut ctx)
                .unwrap();
            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
            assert_eq!(
                super::super::int_width::IntWidthPass
                    .run(&mut f, &mut ctx)
                    .unwrap()
                    .total(),
                0
            );
            for (_, inst) in f.dfg.insts().filter(|(_, inst)| !inst.is_tombstone()) {
                assert!(inst.loc.is_some(), "新指令须继承比较的源码位置");
                if inst.opcode == Opcode::Icmp {
                    for &value in &inst.operands {
                        let ty = f.dfg.value_type(value).unwrap();
                        let width = f.types.borrow().scalar_bits(ty).unwrap();
                        assert!(machine.int_widths().iter().any(|&w| u32::from(w) == width));
                    }
                }
            }
            execute_cases(&f, bits, "promote");
        }
    }
}

#[test]
fn parameterless_bool_comparison_requires_legalization() {
    let machine = crate::x86::TargetMachine::new();
    let mut b = FunctionBuilder::new(
        "bool_cmp",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::BOOL]),
    );
    b.create_entry_block();
    let negative = b.const_int(1, TypeId::BOOL);
    let zero = b.const_int(0, TypeId::BOOL);
    let result = b.icmp(IntCC::Slt, negative, zero);
    b.ret(&[result]);
    let f = b.finish().unwrap();
    // 无参数函数不能依赖参数合法化的入口条件，i1 比较本身必须触发。
    assert!(super::super::needs_scalar_legalize(&machine, &f));
}

#[test]
fn parsed_comparisons_preserve_predicates_on_narrow_computational_limbs() {
    for w in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let bits = 2 * w - 1;
            let original = build(bits, endian);
            let layout = original.types.borrow().data_layout.to_string();
            // 下面用 LLVM 解析器读回，必须打印严格 LLVM 文本（Forge 方言不可解析）。
            let original =
                forge_ir::text::TextExt::to_text(&original, &forge_ir_llvm_text::LlvmPrint)
                    .expect("print");
            let text = format!("target datalayout = \"{layout}\"\n{original}");
            let module = forge_ir_llvm::parse_module(&text).unwrap();
            let mut parsed = module.iter_functions().next().unwrap().clone();
            Verifier::with_ctx(parsed.types.clone())
                .verify(&parsed)
                .unwrap();
            split(&mut parsed, w).unwrap();
            Verifier::with_ctx(parsed.types.clone())
                .verify(&parsed)
                .unwrap();
            execute_cases(&parsed, bits, &format!("parsed W={w}"));
        }
    }
}
