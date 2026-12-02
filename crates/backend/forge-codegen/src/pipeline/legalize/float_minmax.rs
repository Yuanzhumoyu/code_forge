//! min/max use the source format's IEEE bit ordering, including signed zero.
//! Hardware instructions disagree on NaNs (especially signaling NaNs), so this
//! contract is shared before register widths, banks and target instructions are chosen.
use super::emit::Emit;
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;

#[cfg(test)]
mod tests;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(op, Opcode::Fmin | Opcode::Fmax)
}

pub(crate) struct FloatMinMaxPass;
impl<M: TargetMachine> LegalizePass<M> for FloatMinMaxPass {
    fn name(&self) -> &'static str {
        "float-minmax"
    }

    fn run(&self, f: &mut Function, _: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        expand(f)
    }
}

pub(super) fn expand(f: &mut Function) -> Result<ChangeSet, IrError> {
    let before = IrSize::of(f);
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, d)| !d.is_tombstone() && handles(d.opcode))
        .map(|(id, _)| id)
        .collect();
    for at in jobs {
        let d = f.dfg.inst_data(at).clone();
        let ([a, b], [output]) = (d.operands.as_slice(), d.results.as_slice()) else {
            return Err(IrError::Semantic(
                "float min/max requires two operands and one result".into(),
            ));
        };
        let ty = f
            .dfg
            .value_type(*output)
            .ok_or_else(|| IrError::Semantic("untyped float min/max result".into()))?;
        if f.dfg.value_type(*a) != Some(ty) || f.dfg.value_type(*b) != Some(ty) {
            return Err(IrError::Semantic(
                "float min/max requires matching types".into(),
            ));
        }
        let fmt = {
            let types = f.types.borrow();
            match types.get(ty) {
                TypeEntry::Float { fmt } => *fmt,
                _ => {
                    return Err(IrError::Semantic(
                        "float min/max requires scalar floats".into(),
                    ));
                }
            }
        };
        // Invalid external formats are input errors, not missing target support.
        // The shared format validator also prevents overflow in total_bits().
        let bits = u32::from(
            fmt.checked_total_bits()
                .ok_or_else(|| IrError::Semantic("invalid float min/max format".into()))?,
        );
        if bits > super::wide_split::MAX_WIDE_BITS {
            return Err(super::wide_shape_unsupported(
                "float min/max format exceeds the integer carrier",
            ));
        }
        let mut e = Emit::before(f, at);
        let raw_ty = e.f.types.int_ty(bits);
        let a = e.reinterpret(*a, raw_ty);
        let b = e.reinterpret(*b, raw_ty);
        let magnitude_mask = e.mask(bits - 1, raw_ty);
        let a_magnitude = e.binary(Opcode::Band, a, magnitude_mask, raw_ty);
        let b_magnitude = e.binary(Opcode::Band, b, magnitude_mask, raw_ty);
        let exponent_mask = e.mask(u32::from(fmt.exp_bits), raw_ty);
        let mantissa_bits = e.constant(u32::from(fmt.mant_bits), raw_ty);
        let infinity = e.binary(Opcode::Ishl, exponent_mask, mantissa_bits, raw_ty);
        let a_nan = e.compare(IntCC::Ugt, a_magnitude, infinity);
        let b_nan = e.compare(IntCC::Ugt, b_magnitude, infinity);
        // A signed comparison detects opposite signs without assuming the host or
        // target integer width. Within negative values magnitude order reverses.
        let zero = e.constant(0, raw_ty);
        let a_negative = e.compare(IntCC::Slt, a, zero);
        let b_negative = e.compare(IntCC::Slt, b, zero);
        let different_sign = e.binary(Opcode::Bxor, a_negative, b_negative, TypeId::BOOL);
        let positive_less = e.compare(IntCC::Ult, a, b);
        let negative_less = e.compare(IntCC::Ugt, a, b);
        let same_sign_less = e.select(a_negative, negative_less, positive_less, TypeId::BOOL);
        let less = e.select(different_sign, a_negative, same_sign_less, TypeId::BOOL);
        let (first, second) = if d.opcode == Opcode::Fmin {
            (a, b)
        } else {
            (b, a)
        };
        let ordered = e.select(less, first, second, raw_ty);
        let value = e.select(b_nan, a, ordered, raw_ty);
        let value = e.select(a_nan, b, value, raw_ty);
        let value = e.reinterpret(value, ty);
        e.f.replace_all_uses(*output, value);
        e.f.tombstone_inst(at);
    }
    Ok(IrSize::of(f).delta_to(before, false))
}
