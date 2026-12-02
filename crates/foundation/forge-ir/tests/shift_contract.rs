//! 移位量独立位宽；源值与结果保持同类型整数，不接受指针或浮点。
use forge_ir::*;

#[test]
fn shift_and_rotate_types_are_unambiguous() {
    for op in [
        Opcode::Ishl,
        Opcode::Ushr,
        Opcode::Sshr,
        Opcode::Rotl,
        Opcode::Rotr,
    ] {
        for (src, count, dst, valid) in [
            (TypeId::I8, TypeId::I128, TypeId::I8, true),
            (TypeId::I128, TypeId::I8, TypeId::I128, true),
            (TypeId::BOOL, TypeId::I32, TypeId::BOOL, true),
            (TypeId::PTR, TypeId::I32, TypeId::PTR, false),
            (TypeId::I32, TypeId::F32, TypeId::I32, false),
            (TypeId::I32, TypeId::I32, TypeId::I64, false),
        ] {
            let mut b = FunctionBuilder::new(
                "shape",
                TypeContext::new(),
                FunctionSignature::new(&[(src, "x"), (count, "n")], &[dst]),
            );
            let (_, p) = b.create_entry_block();
            let value = b.emit1(op, p, vec![], dst, InstFlags::NONE);
            b.ret(&[value]);
            let f = b.finish().unwrap();
            assert_eq!(
                Verifier::with_ctx(f.types.clone()).verify(&f).is_ok(),
                valid,
                "{op:?} {src:?} {count:?} {dst:?}"
            );
        }
    }
}
