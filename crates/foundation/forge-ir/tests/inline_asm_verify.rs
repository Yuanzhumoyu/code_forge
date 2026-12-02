use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId, Verifier};

#[test]
fn inline_asm_outputs_are_ssa_values_with_constraint_defined_arity() {
    for count in [0, 1, 2] {
        let mut b = FunctionBuilder::new(
            "asm_outputs",
            TypeContext::new(),
            FunctionSignature::new(&[], &vec![TypeId::I32; count]),
        );
        let (entry, _) = b.create_entry_block();
        b.switch_to_block(entry);
        let constraints = vec!["o,g"; count].join(";");
        let result = b.inline_asm_with(&constraints, "", &[], &vec![TypeId::I32; count]);
        b.ret(&result);
        let f = b.finish().unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
