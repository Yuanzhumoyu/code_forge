//! 枚举的物理 tag 与语义判别分离；位置、编码和变体字段均消费 rustc 布局。
//! 地址运算使用目标 usize，访存使用 tag 自身宽度，判别值使用 MIR 结果类型；
//! 三者不能因宿主为 64 位就统一成 I64，字节序也必须来自目标布局。
use super::*;
use rustc_abi::{TagEncoding, VariantIdx, Variants};
use rustc_middle::ty::layout::TyAndLayout;

#[cfg(test)]
mod tests;

/// 保留源值符号性，结果宽度由 MIR 判别类型指定，与指针宽度无关。
fn cast_integer(b: &mut FunctionBuilder, value: Value, target: TypeId, signed: bool) -> Value {
    let source = b
        .value_type(value)
        .expect("discriminant has an integer type");
    if source == target {
        value
    } else if b.type_ctx().scalar_bits(source) > b.type_ctx().scalar_bits(target) {
        b.ireduce(value, target)
    } else if signed {
        b.sextend(value, target)
    } else {
        b.uextend(value, target)
    }
}

/// niche 回绕发生在物理 tag 的位宽内，之后才能扩展并比较。
/// 单 niche 也使用同一公式，niche 对应的变体不一定是第零个。
fn decode_niche(
    b: &mut FunctionBuilder,
    raw: Value,
    result: TypeId,
    start: u128,
    first: u32,
    last: u32,
    untagged: u32,
) -> Value {
    let tag_ty = b.value_type(raw).expect("niche has a type");
    let start = b.const_int(start as i128, tag_ty);
    let relative = b.isub(raw, start);
    let compare_ty = if b.type_ctx().scalar_bits(tag_ty) < Some(u32::BITS) {
        TypeId::I32
    } else {
        tag_ty
    };
    let relative_cmp = cast_integer(b, relative, compare_ty, false);
    let max = b.const_int(last - first, compare_ty);
    let is_niche = b.icmp(IntCC::Ule, relative_cmp, max);
    let relative = cast_integer(b, relative, result, false);
    let first = b.const_int(first, result);
    let tagged = b.iadd(relative, first);
    let untagged = b.const_int(untagged, result);
    b.select(is_niche, tagged, untagged)
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(super) fn type_layout(&self, ty: Ty<'tcx>) -> Result<TyAndLayout<'tcx>, ForgeError> {
        self.tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .map_err(|e| ForgeError::Message(format!("layout for {ty}: {e:?}")))
    }

    /// Downcast 只改变布局视图，不改变基地址；后续字段偏移以该变体为准。
    pub(super) fn place_field_offset(
        &self,
        ty: Ty<'tcx>,
        variant: Option<VariantIdx>,
        field: usize,
    ) -> Result<u64, ForgeError> {
        let mut layout = self.type_layout(ty)?;
        if let Some(variant) = variant {
            layout = layout.for_variant(&crate::abi::MonoLayoutCx(self.tcx), variant);
        }
        if field >= layout.fields.count() {
            return Err(ForgeError::Message(format!(
                "field {field} outside layout of {ty}, variant {variant:?}"
            )));
        }
        Ok(layout.fields.offset(field).bytes())
    }

    fn tag_geometry(
        &self,
        layout: TyAndLayout<'tcx>,
    ) -> Result<(u64, u64, TypeId, bool), ForgeError> {
        let Variants::Multiple { tag, tag_field, .. } = layout.variants else {
            return Err(ForgeError::Message(
                "tag requested for enum without a tag".into(),
            ));
        };
        // 指针 niche 的大小来自目标地址空间；整数 tag 可以比目标指针更宽或更窄。
        // 不按 Scalar/ScalarPair/Memory 猜宽度，也不把窄 tag 扩成机器字写回。
        let bytes = tag.primitive().size(&self.tcx).bytes();
        let ty = self.builder.int_type((bytes * 8) as u32);
        // tag_field 才是 niche 的布局位置；第二个字段是否为指针不能决定偏移。
        let offset = layout.fields.offset(tag_field.index()).bytes();
        if offset
            .checked_add(bytes)
            .is_none_or(|end| end > layout.size.bytes())
        {
            return Err(ForgeError::Message(
                "enum tag extends outside object".into(),
            ));
        }
        let signed = matches!(tag.primitive(), rustc_abi::Primitive::Int(_, true));
        Ok((offset, bytes, ty, signed))
    }

    fn tag_endian(&self) -> Endianness {
        match self.tcx.data_layout.endian {
            rustc_abi::Endian::Little => Endianness::Little,
            rustc_abi::Endian::Big => Endianness::Big,
        }
    }

    /// 检查 MIR `Place` 路径上是否经过 `#[repr(packed)]` 结构体字段；
    /// 若未经过 packed 投影，则地址至少满足其类型的自然 ABI 对齐。
    fn place_has_no_packed_projection(&self, place: &mir::Place<'tcx>) -> bool {
        for (base, elem) in place.iter_projections() {
            if matches!(elem, mir::ProjectionElem::Field(..)) {
                let base_ty = base.ty(&self.body.local_decls, self.tcx).ty;
                if let ty::TyKind::Adt(adt, _) = base_ty.kind()
                    && adt.repr().packed()
                {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn read_discriminant(
        &mut self,
        place: &mir::Place<'tcx>,
    ) -> Result<Value, ForgeError> {
        let ty = place.ty(&self.body.local_decls, self.tcx).ty;
        let layout = self.type_layout(ty)?;
        let result = map_type(
            ty.discriminant_ty(self.tcx),
            self.tcx,
            self.builder.type_ctx(),
        )?;
        match &layout.variants {
            Variants::Empty => Err(ForgeError::Message(format!(
                "discriminant of uninhabited {ty}"
            ))),
            Variants::Single { index } => {
                // 唯一变体可能有显式 repr 判别；无 tag 时不读取 payload。
                let value = ty
                    .discriminant_for_variant(self.tcx, *index)
                    .map_or(0, |d| d.val);
                Ok(self.builder.const_int(value as i128, result))
            }
            Variants::Multiple { tag_encoding, .. } => {
                let (offset, bytes, tag_ty, signed) = self.tag_geometry(layout)?;
                let addr = self.place_addr(place);
                let addr = self.byte_offset(addr, offset);
                let size_ty = self.usize_ty();
                let endian = self.tag_endian();
                let aligned = matches!(bytes, 1 | 2 | 4 | 8)
                    && offset % bytes == 0
                    && layout.align.bytes() >= bytes
                    && self.place_has_no_packed_projection(place);
                let raw = if aligned {
                    self.builder.load(addr, tag_ty)
                } else {
                    super::storage::load_integer(
                        &mut self.builder,
                        size_ty,
                        addr,
                        tag_ty,
                        bytes,
                        endian,
                    )
                };
                Ok(match tag_encoding {
                    TagEncoding::Direct => cast_integer(&mut self.builder, raw, result, signed),
                    TagEncoding::Niche {
                        niche_start,
                        niche_variants,
                        untagged_variant,
                    } => decode_niche(
                        &mut self.builder,
                        raw,
                        result,
                        *niche_start,
                        niche_variants.start.as_u32(),
                        niche_variants.last.as_u32(),
                        untagged_variant.as_u32(),
                    ),
                })
            }
        }
    }

    /// Aggregate 与 SetDiscriminant 共用唯一编码入口；untagged 变体保留 payload。
    pub(super) fn write_discriminant(
        &mut self,
        place: &mir::Place<'tcx>,
        addr: Value,
        ty: Ty<'tcx>,
        variant: VariantIdx,
    ) -> Result<(), ForgeError> {
        let layout = self.type_layout(ty)?;
        if layout.is_variant_uninhabited(variant) {
            return Err(ForgeError::Message(format!(
                "constructing uninhabited variant {variant:?} of {ty}"
            )));
        }
        let bits = match &layout.variants {
            Variants::Empty => unreachable!("uninhabited layout rejected"),
            Variants::Single { .. } => return Ok(()),
            Variants::Multiple {
                tag_encoding: TagEncoding::Direct,
                ..
            } => {
                ty.discriminant_for_variant(self.tcx, variant)
                    .ok_or_else(|| ForgeError::Message(format!("missing discriminant for {ty}")))?
                    .val
            }
            Variants::Multiple {
                tag_encoding:
                    TagEncoding::Niche {
                        niche_start,
                        niche_variants,
                        untagged_variant,
                    },
                ..
            } => {
                if variant == *untagged_variant {
                    return Ok(());
                }
                let relative = variant
                    .as_u32()
                    .checked_sub(niche_variants.start.as_u32())
                    .filter(|_| variant <= niche_variants.last)
                    .ok_or_else(|| ForgeError::Message("variant outside niche range".into()))?;
                niche_start.wrapping_add(u128::from(relative))
            }
        };
        let (offset, bytes, tag_ty, _) = self.tag_geometry(layout)?;
        let value = self.builder.const_int(bits as i128, tag_ty);
        let addr = self.byte_offset(addr, offset);
        let size_ty = self.usize_ty();
        let endian = self.tag_endian();
        let aligned = matches!(bytes, 1 | 2 | 4 | 8)
            && offset % bytes == 0
            && layout.align.bytes() >= bytes
            && self.place_has_no_packed_projection(place);
        if aligned {
            self.builder.store(value, addr);
        } else {
            super::storage::store_integer(&mut self.builder, size_ty, addr, value, bytes, endian);
        }
        Ok(())
    }
}
