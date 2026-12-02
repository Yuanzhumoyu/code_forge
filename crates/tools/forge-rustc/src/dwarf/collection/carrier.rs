//! 后端标量存储事实随快照保留，不以对象总大小猜 pointer/metadata 类型。
use super::{Carrier, FloatRepresentation, Primitive, Representation};
use rustc_abi::{BackendRepr, Float};
use rustc_middle::ty::TyCtxt;

pub(super) fn primitive(tcx: TyCtxt<'_>, primitive: rustc_abi::Primitive) -> Carrier {
    let bytes = primitive.size(&tcx).bytes();
    let primitive = match primitive {
        rustc_abi::Primitive::Int(_, signed) => Primitive::Integer { signed },
        rustc_abi::Primitive::Pointer(space) => Primitive::Pointer {
            address_space: space.0,
        },
        rustc_abi::Primitive::Float(format) => Primitive::Float(match format {
            Float::F16 | Float::F32 | Float::F64 | Float::F128 => FloatRepresentation::Ieee,
            Float::F16B => FloatRepresentation::BFloat,
            Float::X87F80 => FloatRepresentation::X87ExplicitInteger,
            Float::PpcF128 => FloatRepresentation::DoubleDouble,
        }),
    };
    Carrier { primitive, bytes }
}

pub(super) fn representation(tcx: TyCtxt<'_>, repr: BackendRepr) -> Representation {
    match repr {
        BackendRepr::Scalar(value) => Representation::Scalar(primitive(tcx, value.primitive())),
        BackendRepr::ScalarPair { a, b, b_offset } => Representation::Pair {
            first: primitive(tcx, a.primitive()),
            second: primitive(tcx, b.primitive()),
            second_offset: b_offset.bytes(),
        },
        BackendRepr::SimdVector { element, count } => Representation::Vector {
            element: primitive(tcx, element.primitive()),
            lanes: count.as_u32(),
        },
        BackendRepr::SimdScalableVector {
            element,
            count,
            number_of_vectors,
        } => Representation::ScalableVector {
            element: primitive(tcx, element.primitive()),
            minimum_lanes: count.as_u32(),
            vectors: number_of_vectors.0,
        },
        BackendRepr::Memory { .. } => Representation::Memory,
    }
}
