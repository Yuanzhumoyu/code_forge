//! 语义判别类型/完整位模式和物理 tag/niche 分开存储，不把两者都变成 u64。
use super::{Collector, Shape, Tag, TagEncoding, Variant, carrier};
use crate::prelude::{Ty, ty};
use rustc_abi::{TagEncoding as RustTagEncoding, Variants};
use rustc_middle::ty::layout::TyAndLayout;

impl<'tcx> Collector<'tcx> {
    pub(crate) fn enumeration(
        &mut self,
        ty: Ty<'tcx>,
        layout: TyAndLayout<'tcx>,
    ) -> Result<Shape, String> {
        let ty::TyKind::Adt(adt, _) = ty.kind() else {
            return Err("enum collection requires an ADT".into());
        };
        let semantic_discriminant = self.intern(ty.discriminant_ty(self.tcx))?;
        let mut variants = Vec::new();
        for (index, variant) in adt.variants().iter_enumerated() {
            let view = layout.for_variant(&crate::abi::MonoLayoutCx(self.tcx), index);
            let names = variant
                .fields
                .iter()
                .enumerate()
                .map(|(index, field)| {
                    if variant.ctor_kind() == Some(rustc_hir::def::CtorKind::Fn) {
                        format!("__{index}")
                    } else {
                        field.name.to_string()
                    }
                })
                .collect();
            let fields = self.fields(view, names)?;
            let discriminant = ty
                .discriminant_for_variant(self.tcx, index)
                .ok_or("debug enum variant lacks its semantic discriminant")?;
            variants.push(Variant {
                name: variant.name.to_string(),
                index: index.as_u32(),
                discriminant_bits: discriminant.val,
                fields,
                uninhabited: layout.is_variant_uninhabited(index),
            });
        }
        let tag = match &layout.variants {
            Variants::Empty => Tag::Empty,
            Variants::Single { index } => Tag::Single {
                variant: index.as_u32(),
            },
            Variants::Multiple {
                tag,
                tag_field,
                tag_encoding,
                ..
            } => Tag::Multiple {
                carrier: carrier::primitive(self.tcx, tag.primitive()),
                offset: layout.fields.offset(tag_field.index()).bytes(),
                encoding: match tag_encoding {
                    RustTagEncoding::Direct => TagEncoding::Direct,
                    RustTagEncoding::Niche {
                        untagged_variant,
                        niche_variants,
                        niche_start,
                    } => TagEncoding::Niche {
                        start: *niche_start,
                        first: niche_variants.start.as_u32(),
                        last: niche_variants.last.as_u32(),
                        untagged: untagged_variant.as_u32(),
                    },
                },
            },
        };
        Ok(Shape::Enumeration {
            variants,
            semantic_discriminant,
            tag,
        })
    }
}
