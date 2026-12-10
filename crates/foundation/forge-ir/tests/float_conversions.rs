//! 饱和转换必须与可能产生 poison 的转换保持独立，文本与缓存不能混淆两者。
use forge_ir::*;
use forge_ir_llvm::parse_module;

#[test]
fn saturating_conversion_roundtrips_and_rejects_wrong_types() {
    for op in ["fptosi_sat", "fptoui_sat"] {
        for bits in [1, 7, 32, 128, 257] {
            let source = format!(
                r#"define i{bits} @cast(double %x) {{
entry:
 %r = {op} double %x to i{bits}
 ret i{bits} %r
}}
"#
            );
            let module = parse_module(&source).unwrap();
            let printed = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            assert_eq!(
                forge_ir::text::TextExt::to_text(
                    &parse_module(&printed).unwrap(),
                    &forge_ir_llvm_text::LlvmPrint
                )
                .expect("print"),
                printed
            );
            let binary = module.to_binary();
            let decoded = Module::from_binary(&binary).unwrap();
            for f in decoded.iter_functions() {
                Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
                assert!(
                    f.dfg
                        .insts()
                        .any(|(_, i)| matches!(i.opcode, Opcode::FptosiSat | Opcode::FptouiSat))
                );
            }
            let mut old = binary;
            old[8] = 16;
            assert!(Module::from_binary(&old).is_err());
        }
    }
    let types = TypeContext::new();
    let mut b = FunctionBuilder::new(
        "bad",
        types,
        FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]),
    );
    let (_, p) = b.create_entry_block();
    let value = b.fptosi_sat(p[0], TypeId::I32);
    b.ret(&[value]);
    let function = b.finish().unwrap();
    assert!(
        Verifier::with_ctx(function.types.clone())
            .verify(&function)
            .is_err()
    );
}
