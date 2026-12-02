//! 类型身份、对象布局和物理载体分别验证；大类型只查询模型，不分配对应大小的内存。
use super::*;
use forge_ir::{DataLayout, Endianness, FunctionBuilder, FunctionSignature};

#[test]
fn integer_identity_preserves_ir_width_in_scalars_and_compound_types() {
    for pointer in [1u32, 2, 3, 4, 8] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut layout = DataLayout {
                endianness: endian,
                ..Default::default()
            };
            layout.pointer_layout.insert(0, (pointer, 1));
            let mut store = TypeStore::with_data_layout(layout.clone());
            for bits in [65535, 65536, 65537, 65538, 131072, u32::MAX] {
                let id = store.int_ty(bits);
                let shape = JitType::from_ir(&store, id);
                assert_eq!(shape, JitType::Int { bits });
                let view = abi::view(&shape, &layout).unwrap();
                assert_eq!(view.size, bits.div_ceil(8));
                assert_eq!(view.align, store.layout(id).unwrap().align);
                if bits < u32::MAX {
                    let vector = store.vector_ty(id, 2);
                    let object = store.struct_anon(vec![id, vector], false);
                    for ty in [vector, object] {
                        let source = JitType::from_ir(&store, ty);
                        assert_eq!(
                            abi::view(&source, &layout).unwrap(),
                            forge_abi::TyView::from_ir_type(&store, ty)
                        );
                    }
                }
            }
            // 两种类型占相同对象字节数，仍须保留不同的有效位宽。
            let a = store.int_ty(65537);
            let b = store.int_ty(65538);
            assert_eq!(store.layout(a).unwrap().size, store.layout(b).unwrap().size);
            assert_ne!(JitType::from_ir(&store, a), JitType::from_ir(&store, b));
        }
    }
}

#[test]
fn wide_source_signature_survives_real_stack_and_indirect_abi_plans() {
    let machine = crate::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    for bits in [65535, 65536, 65537, 65538, 131072] {
        let types = forge_ir::TypeContext::new();
        let ty = types.int_ty(bits);
        let mut builder =
            FunctionBuilder::new("wide", types, FunctionSignature::new(&[(ty, "value")], &[]));
        builder.create_entry_block();
        builder.ret(&[]);
        let function = builder.finish().unwrap();
        let source = JitSigShape::from_function(&function, false, false).unwrap();
        assert_eq!(source.params, [JitType::Int { bits }]);
        for conv in ["sysv64", "win64"] {
            let object = abi::view(&source.params[0], &DataLayout::default()).unwrap();
            let plan = crate::pipeline::abi_target::plan_for_signature(
                &machine,
                &registry,
                conv,
                &forge_abi::Signature::new(vec![("value".into(), object)], None),
                forge_abi::TyView::ptr(8),
            )
            .unwrap();
            let projected = abi::shape(&source, &plan).unwrap();
            if conv == "sysv64" {
                assert!(matches!(
                    plan.args[0].place,
                    forge_abi::Placement::Stack { .. }
                ));
                assert_eq!(projected.params, source.params);
            } else {
                assert!(matches!(
                    plan.args[0].place,
                    forge_abi::Placement::Indirect { .. }
                ));
                assert_eq!(projected.params, [JitType::Ptr { addr_space: 0 }]);
            }
        }
    }
}

#[test]
#[cfg(feature = "jit")]
fn target_pointer_description_never_wraps_to_a_host_width() {
    use crate::TargetMachine;
    use crate::jit::JitValue;
    let context = crate::CompileContext::new(
        std::sync::Arc::new(crate::x86::TargetMachine::new()),
        crate::CompileOptions::off(),
    );
    let host = forge_isa_runtime::machine::host::HostAbi::new(
        context.machine().isa_info().name(),
        "host",
        std::sync::Arc::new(|_: &forge_isa_runtime::machine::call_plan::CallRequest| {
            Err(forge_isa_runtime::machine::call_plan::CallPlanError::NoPlanner)
        }),
        Default::default(),
        forge_isa_runtime::machine::host::HostEnvironment::native(),
    );
    for bytes in [
        1,
        2,
        3,
        4,
        8,
        8192,
        8192 + std::mem::size_of::<usize>() as u32,
        u32::MAX / 8,
    ] {
        let mut store = TypeStore::new();
        store.data_layout.endianness = host.layout().endianness;
        store.data_layout.pointer_layout.insert(0, (bytes, 1));
        let target = context.target_for(&store.data_layout).unwrap();
        assert_eq!(target.pointer_bits(), bytes * 8);
        assert_eq!(
            <usize as JitValue>::jit_type(&target),
            JitType::Int { bits: bytes * 8 }
        );
        assert_eq!(
            <isize as JitValue>::jit_type(&target),
            JitType::Int { bits: bytes * 8 }
        );
        assert_eq!(
            host.supports(&target),
            bytes == std::mem::size_of::<usize>() as u32
        );
    }
    let mut store = TypeStore::new();
    store.data_layout.pointer_layout.insert(0, (u32::MAX, 1));
    assert!(context.target_for(&store.data_layout).is_err());
}

#[test]
fn binding_layout_errors_use_the_checked_ir_query_for_every_shape() {
    let wide = JitType::Int { bits: u32::MAX };
    let oversized_vector = JitType::Vector {
        elem: Box::new(wide.clone()),
        lanes: 2,
    };
    let oversized_array = JitType::Array {
        elem: Box::new(wide),
        len: u64::MAX,
    };
    for invalid in [oversized_vector, oversized_array] {
        for shape in [
            invalid.clone(),
            JitType::Array {
                elem: Box::new(invalid.clone()),
                len: 1,
            },
            JitType::Struct {
                size: 1,
                align: 1,
                packed: false,
                fields: vec![invalid],
            },
        ] {
            assert!(abi::view(&shape, &DataLayout::default()).is_err());
        }
    }
    let mut bad_layout = DataLayout::default();
    bad_layout.pointer_layout.insert(0, (0, 1));
    for shape in [
        JitType::Int { bits: 8 },
        JitType::Struct {
            size: 8,
            align: 1,
            packed: false,
            fields: vec![],
        },
    ] {
        assert!(abi::view(&shape, &bad_layout).is_err());
    }
}
