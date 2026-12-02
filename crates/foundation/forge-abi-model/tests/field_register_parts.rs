//! 字段的对象偏移和有效字节是两个事实：窄浮点的对象填充不占寄存器有效位。
use forge_abi_model::{Carrier, Elem, RegisterPart, TyField, TyView};
use forge_ir::ir::types::FloatFmt;

#[test]
fn field_projection_distinguishes_storage_from_payload_and_keeps_vector_bits() {
    let padded = TyView::float(FloatFmt::F32, 8, 8);
    let v = TyView::vector(Elem::Int { bits: 16 }, 4, 2);
    let obj = TyView::aggregate(
        32,
        8,
        vec![TyField::new(16, v), TyField::new(0, padded.clone())],
    );
    assert_eq!(
        RegisterPart::from_fields(&obj),
        Some(vec![
            RegisterPart {
                offset: 0,
                size: 4,
                carrier: Carrier::Float {
                    format: FloatFmt::F32
                }
            },
            RegisterPart {
                offset: 16,
                size: 8,
                carrier: Carrier::Vector { bits: 64 }
            },
        ])
    );
    assert_eq!(RegisterPart::from_fields(&padded), None);
    assert_eq!(
        RegisterPart::from_leaf(0, &TyView::float(FloatFmt::F64, 4, 4)),
        None
    );
    assert_eq!(RegisterPart::from_leaf(u32::MAX - 1, &padded), None);
    assert_eq!(
        RegisterPart::from_fields(&TyView::aggregate(16, 8, vec![])),
        None
    );
}
