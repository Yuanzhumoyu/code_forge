//! 位操作的类型契约：计数与反转同源类型，字节反转拒绝非整字节位宽。
use forge_ir::*;

fn build(op: Opcode, src: TypeId, dst: TypeId, types: TypeContext) -> Function {
    let mut b = FunctionBuilder::new(
        "shape",
        types,
        FunctionSignature::new(&[(src, "x")], &[dst]),
    );
    let (_, args) = b.create_entry_block();
    let value = b.emit1(op, vec![args[0]], vec![], dst, InstFlags::NONE);
    b.ret(&[value]);
    b.finish().unwrap()
}

#[test]
fn bit_operations_reject_ambiguous_types_and_partial_bytes() {
    for op in [
        Opcode::Clz,
        Opcode::Ctz,
        Opcode::Popcnt,
        Opcode::Bitreverse,
        Opcode::Bswap,
    ] {
        for src in [TypeId::F32, TypeId::PTR, TypeId::V128] {
            let f = build(op, src, src, TypeContext::new());
            assert!(
                Verifier::with_ctx(f.types.clone()).verify(&f).is_err(),
                "{op:?} {src:?}"
            );
        }
        let f = build(op, TypeId::I64, TypeId::I32, TypeContext::new());
        assert!(Verifier::with_ctx(f.types.clone()).verify(&f).is_err());
        for bits in [1, 3, 7, 8, 24, 65, 128, 257, 1024] {
            let types = TypeContext::new();
            let ty = types.int_ty(bits);
            let f = build(op, ty, ty, types);
            let expected = op != Opcode::Bswap || bits.is_multiple_of(8);
            assert_eq!(
                Verifier::with_ctx(f.types.clone()).verify(&f).is_ok(),
                expected,
                "{op:?} i{bits}"
            );
        }
    }
}
