use super::*;
use rustc_ast::expand::allocator::{ALLOCATOR_METHODS, AllocatorMethodInput};

#[test]
fn allocator_method_table_preserves_target_signature_and_forwarding() {
    let mut methods = ALLOCATOR_METHODS.to_vec();
    methods.push(AllocatorMethod {
        name: rustc_span::sym::alloc_error_handler,
        special: None,
        inputs: &[AllocatorMethodInput {
            name: "layout",
            ty: AllocatorTy::Layout,
        }],
        output: AllocatorTy::Never,
    });
    for (bits, ty) in [
        (8, TypeId::I8),
        (16, TypeId::I16),
        (32, TypeId::I32),
        (64, TypeId::I64),
    ] {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = RuntimeLayout::new(
                crate::types::data_layout_for(bits, endian, Mangling::WindowsCoff),
                false,
            )
            .unwrap();
            // 独立写出 rustc 方法表的 ABI 期望，不重复生产代码的展开过程。
            let signatures = [
                vec![ty, ty],
                vec![TypeId::PTR, ty, ty],
                vec![TypeId::PTR, ty, ty, ty],
                vec![ty, ty],
                vec![ty, ty],
            ];
            for (i, method) in methods.iter().enumerate() {
                let f = shim(&target, "shim", FuncRef::new(17), method).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                assert_eq!(f.param_types(), signatures[i]);
                assert_eq!(
                    f.types.borrow().data_layout.pointer_size(0),
                    u32::from(bits / 8)
                );
                let calls: Vec<_> = f
                    .dfg
                    .insts()
                    .filter(|(_, inst)| inst.opcode == Opcode::Call)
                    .collect();
                assert_eq!(calls.len(), 1);
                assert_eq!(
                    calls[0].1.operands.as_slice(),
                    f.dfg.block_param_values(f.entry())
                );
                assert!(
                    calls[0]
                        .1
                        .immediates
                        .contains(&Immediate::Func(FuncRef::new(17)))
                );
                let term = f.dfg.inst_data(f.dfg.block(f.entry()).terminator());
                if i == 4 {
                    assert_eq!(term.opcode, Opcode::Unreachable);
                } else {
                    assert_eq!(term.opcode, Opcode::Ret);
                    assert_eq!(term.operands, calls[0].1.results);
                }
            }
        }
    }
}
