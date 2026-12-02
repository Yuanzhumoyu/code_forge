//! 固定 rustc 的 coercion 形状与源对象投影；覆盖非宿主宽度和两种端序。
use super::*;
use rustc_abi::Size;
use rustc_target::callconv::Uniform;

#[test]
fn indirect_slots_preserve_pointer_address_space_and_object_layout_independently() {
    for types in contexts() {
        let pointer = types.pointer_ty(17);
        types
            .borrow_mut()
            .data_layout
            .pointer_layout
            .insert(17, (3, 8));
        let parameter = Parameter {
            size: 37,
            passing: Passing::Indirect {
                align: 16,
                pointer,
                attrs: ParamAttributes {
                    inreg: true,
                    ..Default::default()
                },
            },
        };
        let slots = parameter.slots();
        assert_eq!(slots.len(), 1);
        assert_eq!(types.size_bytes(slots[0].0), 3);
        assert_eq!(types.borrow().alignment(slots[0].0), 8);
        assert_eq!(
            types.borrow().get(slots[0].0),
            &TypeEntry::Pointer { addr_space: 17 }
        );
        assert!(slots[0].1.inreg);
        assert!(parameter.returns().is_empty());
    }
}

#[test]
fn sret_uses_fnabi_attributes_and_object_alignment_without_reclassifying_storage() {
    for types in contexts() {
        // 对象大小／对齐、地址空间和指针宽度彼此独立；旧MIR重建会丢失InReg。
        let pointer = types.pointer_ty(17);
        types
            .borrow_mut()
            .data_layout
            .pointer_layout
            .insert(17, (3, 8));
        let result = Parameter {
            size: 37,
            passing: Passing::Indirect {
                align: 32,
                pointer,
                attrs: ParamAttributes {
                    inreg: true,
                    ..Default::default()
                },
            },
        };
        let attrs = result.sret_attributes(&types).unwrap();
        assert!(attrs.inreg);
        assert_eq!(attrs.align, 32);
        assert_eq!(types.size_bytes(attrs.sret.unwrap()), 37);
        assert_eq!(types.borrow().alignment(attrs.sret.unwrap()), 1);
        assert_eq!(types.size_bytes(result.slots()[0].0), 3);
        assert!(result.slots()[0].1.sret.is_none());
        assert!(result.returns().is_empty());
    }
}

#[test]
fn sret_declaration_rejects_other_modes_and_unrepresentable_alignment() {
    let types = TypeContext::new();
    let direct = Parameter {
        size: 4,
        passing: Passing::Direct(vec![Piece {
            offset: 0,
            ty: TypeId::I32,
            attrs: ParamAttributes::default(),
        }]),
    };
    assert!(direct.sret_attributes(&types).is_err());
    let indirect = Parameter {
        size: 37,
        passing: Passing::Indirect {
            align: u64::from(u32::MAX) + 1,
            pointer: types.pointer_ty(0),
            attrs: ParamAttributes::default(),
        },
    };
    assert!(indirect.sret_attributes(&types).is_err());
}

#[test]
fn non_ieee_register_formats_fail_before_becoming_same_width_ieee_values() {
    for types in contexts() {
        for reg in [
            Reg::x87_f80(),
            Reg {
                kind: RegKind::PpcF128,
                size: Size::from_bits(128),
            },
            // 截断到 u16 后会误成 16 位；必须在选择 IEEE 格式前拒绝。
            Reg {
                kind: RegKind::Float,
                size: Size::from_bits(65_552),
            },
            Reg {
                kind: RegKind::Integer,
                size: Size::from_bits(1u64 << 32),
            },
            Reg::opaque_vector(Size::from_bytes(1u64 << 32)),
        ] {
            assert!(cast_passing(&reg.into(), 0, &types).is_err());
        }
        let ieee = register(&types, Reg::f128()).unwrap();
        assert_eq!(
            types.borrow().get(ieee),
            &TypeEntry::Float {
                fmt: FloatFmt::F128
            }
        );
    }
}

fn vector_reg(hint_vector_elem: rustc_abi::Primitive, bytes: u64) -> Reg {
    Reg {
        kind: RegKind::Vector { hint_vector_elem },
        size: Size::from_bytes(bytes),
    }
}

#[test]
fn cast_vector_keeps_lane_type_count_and_target_address_space() {
    use rustc_abi::{AddressSpace, Float, Integer, Primitive};
    for types in contexts() {
        types
            .borrow_mut()
            .data_layout
            .pointer_layout
            .insert(17, (3, 8));
        let pointer_bytes = u64::from(types.size_bytes(TypeId::PTR));
        // 非默认地址空间每个指针占三字节而按八字节对齐；lane 数按存储宽度算，不按步长算。
        for (reg, elem, len) in [
            (Reg::opaque_vector(Size::from_bytes(16)), TypeId::I8, 16),
            (
                vector_reg(Primitive::Int(Integer::I32, false), 16),
                TypeId::I32,
                4,
            ),
            (vector_reg(Primitive::Float(Float::F32), 16), TypeId::F32, 4),
            (
                vector_reg(Primitive::Float(Float::F16B), 8),
                types.float_ty_fmt(FloatFmt::BF16),
                4,
            ),
            (
                vector_reg(Primitive::Pointer(AddressSpace(0)), 2 * pointer_bytes),
                TypeId::PTR,
                2,
            ),
            (
                vector_reg(Primitive::Pointer(AddressSpace(17)), 12),
                types.pointer_ty(17),
                4,
            ),
        ] {
            let (ty, pieces, _) = project(reg.into(), 0, &types);
            assert_eq!(types.borrow().get(ty), &TypeEntry::Vector { elem, len });
            assert_eq!(u64::from(types.size_bytes(ty)), reg.size.bytes());
            assert_eq!(pieces.len(), 1);
            assert_eq!((pieces[0].ty, pieces[0].offset), (ty, 0));
        }
    }
}

#[test]
fn cast_vector_rejects_partial_empty_and_unrepresentable_registers() {
    use rustc_abi::{Float, Integer, Primitive};
    let lane = Primitive::Int(Integer::I32, true);
    for types in contexts() {
        for reg in [
            vector_reg(lane, 15),
            vector_reg(lane, 0),
            // lane 数可表示，但 IR 的整向量位宽会溢出。
            vector_reg(lane, 1 << 29),
            vector_reg(lane, 1 << 34),
            vector_reg(Primitive::Float(Float::X87F80), 20),
            vector_reg(Primitive::Float(Float::PpcF128), 32),
        ] {
            assert!(register(&types, reg).is_err(), "{reg:?}");
        }
    }
}

fn contexts() -> impl Iterator<Item = TypeContext> {
    [8, 16, 32, 64, 128].into_iter().flat_map(|bits| {
        [Endianness::Little, Endianness::Big]
            .into_iter()
            .map(move |endian| {
                let types = TypeContext::new();
                types
                    .borrow_mut()
                    .set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                types
            })
    })
}

fn project(
    cast: CastTarget,
    padding: usize,
    types: &TypeContext,
) -> (TypeId, Vec<Piece>, ParamAttributes) {
    let passing = cast_passing(&cast, padding, types).unwrap();
    let Passing::Cast {
        ty,
        ref parts,
        ref attrs,
        padding: actual,
    } = passing
    else {
        panic!("cast shape")
    };
    assert_eq!(actual, padding);
    let plan = Parameter {
        size: 128,
        passing: passing.clone(),
    };
    let slots = plan.slots();
    assert_eq!(slots.len(), padding + 1);
    assert!(slots[..padding].iter().all(|(ty, attrs)| *ty == TypeId::I32
        && !attrs.consecutive
        && !attrs.inreg
        && !attrs.signext
        && !attrs.zeroext
        && attrs.byval.is_none()
        && attrs.sret.is_none()));
    assert_eq!(slots[padding].0, ty);
    assert_eq!(slots[padding].1.consecutive, attrs.consecutive);
    assert_eq!(plan.returns(), [ty]);
    (ty, parts.clone(), attrs.clone())
}

#[test]
fn uniform_cast_keeps_short_tail_and_scalar_padding_slots() {
    for types in contexts() {
        let (ty, parts, _) = project(
            Uniform::new(Reg::i64(), Size::from_bytes(20)).into(),
            2,
            &types,
        );
        assert_eq!(types.size_bytes(ty), 24);
        assert_eq!(
            parts.iter().map(|p| p.offset).collect::<Vec<_>>(),
            [0, 8, 16]
        );
        assert!(parts.iter().all(|p| p.ty == TypeId::I64));
        let (ty, parts, _) = project(Reg::i32().into(), 3, &types);
        assert_eq!(ty, TypeId::I32);
        assert_eq!(parts.len(), 1);
    }
}

#[test]
fn mixed_prefix_uses_target_struct_layout_and_offset_pair_uses_source_offset() {
    for types in contexts() {
        let cast = CastTarget::pair(Reg::i8(), Reg::f64());
        let (ty, parts, _) = project(cast, 1, &types);
        let expected = u64::from(types.alignment(TypeId::F64));
        assert_eq!(
            parts.iter().map(|p| p.offset).collect::<Vec<_>>(),
            [0, expected]
        );
        assert_eq!(
            u64::from(types.borrow().field_offset(ty, 1).unwrap()),
            expected
        );
        let (ty, parts, _) = project(
            CastTarget::offset_pair(Reg::i8(), Size::from_bytes(29), Reg::f64()),
            0,
            &types,
        );
        assert_eq!(parts.iter().map(|p| p.offset).collect::<Vec<_>>(), [0, 29]);
        assert_eq!(
            u64::from(types.borrow().field_offset(ty, 1).unwrap()),
            expected
        );
        assert_eq!(parts[1].ty, TypeId::F64);
    }
}

#[test]
fn consecutive_i128_remains_a_single_aggregate_carrier() {
    for types in contexts() {
        let (ty, parts, attrs) = project(
            Uniform::consecutive(Reg::i128(), Size::from_bytes(16)).into(),
            0,
            &types,
        );
        assert!(types.borrow().is_aggregate(ty));
        assert_eq!(types.size_bytes(ty), 16);
        assert_eq!(parts.len(), 1);
        assert!(attrs.consecutive);
        let (ty, _, attrs) = project(Reg::i128().into(), 0, &types);
        assert!(!types.borrow().is_aggregate(ty));
        assert!(!attrs.consecutive);
    }
}

#[test]
fn invalid_uniform_and_offset_pair_are_rejected() {
    let types = TypeContext::new();
    assert!(
        cast_passing(
            &Uniform::new(Reg::f64(), Size::from_bytes(12)).into(),
            0,
            &types
        )
        .is_err()
    );
    assert!(
        cast_passing(
            &CastTarget::offset_pair(Reg::i64(), Size::from_bytes(4), Reg::i64()),
            0,
            &types
        )
        .is_err()
    );
}

#[test]
fn abi_affecting_inreg_and_extensions_are_preserved_for_shared_classification() {
    let mut attrs = ArgAttributes::new();
    attrs.ext(ArgExtension::Sext);
    assert!(attributes(&attrs).signext);
    attrs.set(ArgAttribute::InReg);
    let mapped = attributes(&attrs);
    assert!(mapped.inreg && mapped.signext);
    assert!(cast_passing(&Reg::i32().into(), 0, &TypeContext::new()).is_ok());
    let cast = CastTarget::from(Reg::i32()).with_attrs(attrs);
    let Passing::Cast { attrs, .. } = cast_passing(&cast, 0, &TypeContext::new()).unwrap() else {
        panic!("cast declaration")
    };
    assert!(attrs.inreg && attrs.signext);
}
