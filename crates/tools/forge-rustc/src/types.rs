//! rustc 类型 → forge-ir 类型映射。
//!
//! 标量和向量形状来自 rustc 的目标布局，在使用它的 TypeContext 内驻留。
//! 类型编号不能跨上下文解释，也不能靠固定编号目录限制后端可接收的类型。
//! 聚合对象的地址表示与 FnAbi 载体分开处理；映射失败必须报告，不能猜测位宽。

use crate::prelude::IrError;
use crate::prelude::*;
use rustc_abi::{BackendRepr, Primitive};

/// 构造测试用自然布局；生产入口从 rustc 的权威布局逐项复制。
#[cfg(test)]
pub fn data_layout_for(
    pointer_bits: u16,
    endianness: Endianness,
    mangling: Mangling,
) -> DataLayout {
    let mut dl = DataLayout::default();
    assert!(pointer_bits > 0 && pointer_bits.is_multiple_of(8));
    let bytes = u32::from(pointer_bits / 8);
    dl.endianness = endianness;
    dl.mangling = mangling;
    dl.pointer_layout.insert(0, (bytes, bytes));
    dl.native_integer_widths.clear();
    dl
}

/// 按 rustc target 构造 IR 数据布局（v28 M4）。
///
/// 此前 `forge-rustc` 从不设置 DataLayout，`PTR` 恒为 64 位——32/16 位目标上
/// 指针/尺寸类型全错。现在每个函数的 `FunctionBuilder` 在发指令前设置它。
pub fn ir_data_layout(tcx: TyCtxt<'_>) -> DataLayout {
    let mangling = if tcx.sess.target.is_like_windows {
        Mangling::WindowsCoff
    } else if tcx.sess.target.is_like_darwin {
        Mangling::MachO
    } else {
        Mangling::Elf
    };
    from_rustc_layout(&tcx.data_layout, mangling)
}

/// 标量对齐来自目标 ABI：32 位指针可以配 4 字节 i64 对齐，16 位指针也可以配
/// 8 字节 i64 对齐。不能从指针宽度或宿主推断；此投影不声明 ISA 计算能力。
fn from_rustc_layout(data: &rustc_abi::TargetDataLayout, mangling: Mangling) -> DataLayout {
    let mut layout = DataLayout {
        endianness: if data.endian == rustc_abi::Endian::Big {
            Endianness::Big
        } else {
            Endianness::Little
        },
        mangling,
        pointer_layout: [(
            0,
            (
                data.pointer_size().bytes() as u32,
                data.pointer_align().bytes() as u32,
            ),
        )]
        .into(),
        integer_alignments: [
            (1, data.i1_align.bytes() as u32),
            (8, data.i8_align.bytes() as u32),
            (16, data.i16_align.bytes() as u32),
            (32, data.i32_align.bytes() as u32),
            (64, data.i64_align.bytes() as u32),
            (128, data.i128_align.bytes() as u32),
        ]
        .into(),
        float_alignments: [
            (16, data.f16_align.bytes() as u32),
            (32, data.f32_align.bytes() as u32),
            (64, data.f64_align.bytes() as u32),
            (128, data.f128_align.bytes() as u32),
        ]
        .into(),
        vector_alignments: data
            .vector_align
            .iter()
            .map(|(size, align)| (size.bits() as u32, align.bytes() as u32))
            .collect(),
        aggregate_align: data.aggregate_align.bytes() as u32,
        native_integer_widths: vec![],
        // rustc TargetDataLayout 不保留栈对齐，后端的 AbiPlan 决定帧契约。
        stack_align: 0,
    };
    // 代码指针地址空间也保留权威布局；数据与代码指针相同仅是常见情况。
    let code = data.instruction_address_space;
    layout.pointer_layout.insert(
        code.0,
        (
            data.pointer_size_in(code).bytes() as u32,
            data.pointer_align_in(code).bytes() as u32,
        ),
    );
    layout
}

/// 普通值与 FnAbi 共用原语投影；相同总位宽不代表相同浮点格式。
pub(crate) fn primitive(types: &TypeContext, p: Primitive) -> Result<TypeId, IrError> {
    Ok(match p {
        Primitive::Int(i, _) => types.int_ty(i.size().bits() as u32),
        Primitive::Float(f) => {
            use rustc_abi::Float;
            let format = match f {
                Float::F16 => FloatFmt::F16,
                Float::F16B => FloatFmt::BF16,
                Float::F32 => FloatFmt::F32,
                Float::F64 => FloatFmt::F64,
                Float::F128 => FloatFmt::F128,
                // IR 的三段格式使用隐含整数位；不能把显式整数位或双分量格式
                // 按 80／128 位宽伪装成 IEEE 类型，后续算术会改变值与 ABI。
                Float::X87F80 | Float::PpcF128 => {
                    return Err(IrError::Unsupported(format!(
                        "floating representation {f:?} requires an explicit-integer-bit or multi-component IR format"
                    )));
                }
            };
            types.float_ty_fmt(format)
        }
        Primitive::Pointer(space) => types.pointer_ty(space.0),
    })
}

pub(crate) fn scalar_or_vector(types: &TypeContext, repr: BackendRepr) -> Result<TypeId, IrError> {
    match repr {
        BackendRepr::Scalar(scalar) => primitive(types, scalar.primitive()),
        BackendRepr::SimdVector { element, count } => {
            // 使用逻辑 lane 数；对象大小可能含尾部填充，不能除以元素大小反推。
            Ok(types.vector_ty(primitive(types, element.primitive())?, count.as_u32()))
        }
        _ => Err(IrError::Unsupported(format!(
            "expected a scalar or fixed vector representation, got {repr:?}"
        ))),
    }
}

pub fn map_type<'tcx>(
    ty: rustc_middle::ty::Ty<'tcx>,
    tcx: TyCtxt<'tcx>,
    types: &TypeContext,
) -> Result<TypeId, IrError> {
    match ty.kind() {
        // bool 的 SSA 运算使用 i1；FnAbi 按 rustc 给出的存储载体处理边界。
        ty::TyKind::Bool => Ok(TypeId::BOOL),
        ty::TyKind::Pat(base, _) => map_type(*base, tcx, types),
        ty::TyKind::Int(_)
        | ty::TyKind::Uint(_)
        | ty::TyKind::Float(_)
        | ty::TyKind::Char
        | ty::TyKind::FnPtr(..) => {
            let layout = tcx
                .layout_of(ty::PseudoCanonicalInput {
                    typing_env: ty::TypingEnv::fully_monomorphized(),
                    value: ty,
                })
                .map_err(|e| IrError::Unsupported(format!("type layout for {ty}: {e:?}")))?;
            scalar_or_vector(types, layout.backend_repr)
        }
        _ if ty.is_simd() => {
            let layout = tcx
                .layout_of(ty::PseudoCanonicalInput {
                    typing_env: ty::TypingEnv::fully_monomorphized(),
                    value: ty,
                })
                .map_err(|e| IrError::Unsupported(format!("SIMD layout for {ty}: {e:?}")))?;
            scalar_or_vector(types, layout.backend_repr)
        }
        ty::TyKind::Tuple(tys) if tys.is_empty() => Ok(TypeId::VOID),
        ty::TyKind::Never => Ok(TypeId::VOID),
        // 指针值的 metadata 由 pointer 模块保留；聚合值在 MIR 内用对象地址表示。
        // 这不是 ABI 分类，不能据此推断整个对象只占一个指针或一个寄存器。
        ty::TyKind::Ref(..)
        | ty::TyKind::RawPtr(..)
        | ty::TyKind::FnDef(..)
        | ty::TyKind::Adt(..)
        | ty::TyKind::Array(..)
        | ty::TyKind::Slice(..)
        | ty::TyKind::Str
        | ty::TyKind::Tuple(..)
        | ty::TyKind::Closure(..)
        | ty::TyKind::CoroutineClosure(..)
        | ty::TyKind::Coroutine(..)
        | ty::TyKind::Dynamic(..)
        | ty::TyKind::Foreign(..) => Ok(TypeId::PTR),
        _ => Err(IrError::Unsupported(format!(
            "type {ty} has no MIR value representation"
        ))),
    }
}

// ============================================================
// 宽度泛化单测（v28 M4）
// ============================================================

#[cfg(test)]
mod width_tests {
    use super::*;

    #[test]
    fn rustc_layout_projection_preserves_scalar_and_pointer_alignment() {
        for pointer_bits in [8, 16, 32, 64, 128] {
            for int_align in [8, 16, 32, 64] {
                for endian in ["e", "E"] {
                    let text = format!(
                        "{endian}-p:{pointer_bits}:8-p1:32:16-P1-i64:{int_align}-i128:128-f64:32-v256:256-a:0:64"
                    );
                    let target = rustc_abi::TargetDataLayout::parse_from_llvm_datalayout_string(
                        &text,
                        rustc_abi::AddressSpace::ZERO,
                    )
                    .unwrap_or_else(|_| panic!("invalid layout {text}"));
                    let layout = from_rustc_layout(&target, Mangling::Elf);
                    assert_eq!(layout.pointer_layout[&0], (pointer_bits / 8, 1));
                    assert_eq!(layout.pointer_layout[&1], (4, 2));
                    assert_eq!(layout.integer_align(64), int_align / 8);
                    assert_eq!(layout.integer_align(128), 16);
                    assert_eq!(layout.float_align(64), 4);
                    assert_eq!(layout.vector_align(256), 32);
                    assert!(layout.native_integer_widths.is_empty());
                }
            }
        }
    }

    #[test]
    fn scalar_projection_preserves_rustc_primitives() {
        use rustc_abi::{AddressSpace, Float, Integer};
        let types = TypeContext::new();
        for integer in [
            Integer::I8,
            Integer::I16,
            Integer::I32,
            Integer::I64,
            Integer::I128,
        ] {
            for signed in [false, true] {
                let mapped = primitive(&types, Primitive::Int(integer, signed)).unwrap();
                assert!(types.is_int(mapped));
                assert_eq!(
                    types.scalar_bits(mapped),
                    Some(integer.size().bits() as u32)
                );
            }
        }
        for float in [Float::F16, Float::F16B, Float::F32, Float::F64, Float::F128] {
            let mapped = primitive(&types, Primitive::Float(float)).unwrap();
            assert!(types.is_float(mapped));
            assert_eq!(types.scalar_bits(mapped), Some(float.size().bits() as u32));
        }
        let half = primitive(&types, Primitive::Float(Float::F16)).unwrap();
        let brain = primitive(&types, Primitive::Float(Float::F16B)).unwrap();
        assert_ne!(half, brain);
        assert_eq!(
            types.borrow().get(brain),
            &TypeEntry::Float {
                fmt: FloatFmt::BF16
            }
        );
        for float in [Float::X87F80, Float::PpcF128] {
            assert!(primitive(&types, Primitive::Float(float)).is_err());
        }
        let mapped = primitive(&types, Primitive::Pointer(AddressSpace(7))).unwrap();
        assert_eq!(
            types.borrow().get(mapped),
            &TypeEntry::Pointer { addr_space: 7 }
        );
    }

    /// 不同上下文先驻留不同类型，确保逻辑形状正确并不依赖编号一致。
    #[test]
    fn vectors_use_the_owning_context_and_logical_lane_count() {
        use rustc_abi::{BackendLaneCount, Integer, Scalar};
        let a = TypeContext::new();
        let b = TypeContext::new();
        b.int_ty(37);
        b.vector_ty(TypeId::I16, 19);
        for lanes in [3, 7, 32] {
            let repr = BackendRepr::SimdVector {
                element: Scalar::Union {
                    value: Primitive::Int(Integer::I8, false),
                },
                count: BackendLaneCount::new::<()>(lanes).unwrap(),
            };
            let va = scalar_or_vector(&a, repr).unwrap();
            let vb = scalar_or_vector(&b, repr).unwrap();
            assert_ne!(va, vb);
            for (types, vector) in [(&a, va), (&b, vb)] {
                assert_eq!(types.borrow().vector_len(vector), Some(lanes as u32));
                assert_eq!(types.borrow().element_type(vector), Some(TypeId::I8));
                let mut builder = FunctionBuilder::new(
                    "vector_identity",
                    types.clone(),
                    FunctionSignature::new(&[(vector, "value")], &[vector]),
                );
                let (entry, values) = builder.create_entry_block();
                builder.switch_to_block(entry);
                builder.ret(&values);
                let function = builder.finish().unwrap();
                Verifier::with_ctx(function.types.clone())
                    .verify(&function)
                    .unwrap();
            }
        }
        assert!(scalar_or_vector(&a, BackendRepr::Memory { sized: true }).is_err());
    }

    #[test]
    fn data_layout_pointer_width_and_native_widths() {
        for (bits, bytes) in [(16u16, 2u32), (32, 4), (64, 8)] {
            let dl = data_layout_for(bits, Endianness::Little, Mangling::Elf);
            assert_eq!(dl.pointer_layout.get(&0), Some(&(bytes, bytes)));
            assert!(
                dl.native_integer_widths.is_empty(),
                "指针宽度不能推断计算能力"
            );
        }
    }

    #[test]
    fn data_layout_endian_and_mangling_are_kept() {
        let dl = data_layout_for(32, Endianness::Big, Mangling::WindowsCoff);
        assert_eq!(dl.endianness, Endianness::Big);
        assert_eq!(dl.mangling, Mangling::WindowsCoff);
    }
}
