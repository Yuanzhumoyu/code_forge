//! 对齐与元素数量必须在构建、文本、二进制往返中保真。
use forge_ir::*;

#[test]
fn allocation_contract_roundtrips_and_rejects_missing_or_invalid_alignment() {
    for bits in [8, 16, 32, 64] {
        let mut b = FunctionBuilder::new(
            "aligned",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::PTR]),
        );
        let mut dl = DataLayout::default();
        dl.pointer_layout.insert(0, (bits / 8, bits / 8));
        b.set_data_layout(dl);
        b.create_entry_block();
        let p = b.alloca_aligned(TypeId::I8, (1u64 << 32) + 3, 128);
        b.ret(&[p]);
        let f = b.finish().unwrap();
        let ValueDef::Inst(id, _) = f.dfg.value_data(p).def else {
            unreachable!()
        };
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let mut m = Module::new();
        m.types = f.types.clone();
        m.add_function(f.clone());
        let m = Module::from_binary(&m.to_binary()).unwrap();
        let restored = m.get_function(FuncRef::new(0));
        assert_eq!(
            restored.dfg.inst_data(id).immediates,
            f.dfg.inst_data(id).immediates
        );
        for imms in [
            vec![Immediate::Type(TypeId::I8), Immediate::Uint(1)],
            AllocaInfo {
                element: TypeId::I8,
                count: 1,
                align: 3,
                address_space: 0,
            }
            .immediates()
            .to_vec(),
            vec![
                Immediate::Type(TypeId::I8),
                Immediate::Uint(1),
                Immediate::Uint(1u64 << 32),
                Immediate::Uint(0),
            ],
        ] {
            let mut bad = f.clone();
            bad.dfg.inst_mut(id).immediates = imms.into();
            assert!(Verifier::with_ctx(bad.types.clone()).verify(&bad).is_err());
            let mut module = Module::new();
            module.types = bad.types.clone();
            module.add_function(bad);
            assert!(Module::from_binary(&module.to_binary()).is_err());
        }
    }
}

#[cfg(feature = "text")]
#[test]
fn textual_alloca_preserves_zero_large_counts_and_explicit_alignment() {
    for count in [0, 1, (1u64 << 32) + 7, u64::MAX] {
        let source = format!(
            "define ptr @f() {{ entry: %p = alloca i8, i64 {count}, align 64\n ret ptr %p\n }}"
        );
        let m = forge_ir::text::parser::parse_module(&source).unwrap();
        let f = m.get_function(FuncRef::new(0));
        let info = AllocaInfo::decode(
            &f.dfg
                .insts()
                .find(|(_, i)| i.opcode == Opcode::Alloca)
                .unwrap()
                .1
                .immediates,
        )
        .unwrap();
        assert_eq!((info.count, info.align), (count, 64));
        let text = forge_ir::text::display::function_to_string(f);
        let restored = forge_ir::text::parser::parse_module(&text).unwrap();
        let got = restored.get_function(FuncRef::new(0));
        assert_eq!(
            AllocaInfo::decode(
                &got.dfg
                    .insts()
                    .find(|(_, i)| i.opcode == Opcode::Alloca)
                    .unwrap()
                    .1
                    .immediates
            )
            .unwrap(),
            info
        );
    }
}

#[cfg(feature = "text")]
#[test]
fn textual_alloca_rejects_truncation_and_dynamic_counts() {
    for operand in [
        "i8, align 4294967296",
        "i8, i64 -1",
        "i8, i128 18446744073709551616",
        "i8, i32 %n",
        "i8, float 3",
        "i8, i32 3, i32 5",
    ] {
        let source =
            format!("define ptr @f(i32 %n) {{ entry: %p = alloca {operand}\n ret ptr %p\n }}");
        assert!(
            forge_ir::text::parser::parse_module(&source).is_err(),
            "{operand}"
        );
    }
}
