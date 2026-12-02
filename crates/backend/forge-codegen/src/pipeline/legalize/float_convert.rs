//! 数值转换先按源格式建立整数位图运算，再由 WideSplit 选择计算肢。
//! 舍入、符号和饱和不依赖宿主浮点环境，也不要求目标有双倍宽整数指令。
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;

mod from_integer;
#[cfg(test)]
mod tests;
mod to_integer;
use super::emit::Emit;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Fptosi
            | Opcode::Fptoui
            | Opcode::FptosiSat
            | Opcode::FptouiSat
            | Opcode::Sitofp
            | Opcode::Uitofp
    )
}

pub(crate) struct FloatConvertPass;
impl<M: TargetMachine> LegalizePass<M> for FloatConvertPass {
    fn name(&self) -> &'static str {
        "float-convert"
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
        .filter(|(_, d)| handles(d.opcode))
        .map(|(i, _)| i)
        .collect();
    for at in jobs {
        let d = f.dfg.inst_data(at).clone();
        let ([input], [output]) = (d.operands.as_slice(), d.results.as_slice()) else {
            return Err(IrError::Semantic(
                "numeric conversion requires one operand and result".into(),
            ));
        };
        let source = f.dfg.value_type(*input).unwrap();
        let target = f.dfg.value_type(*output).unwrap();
        let from_integer = matches!(d.opcode, Opcode::Sitofp | Opcode::Uitofp);
        let (integer_ty, float_ty) = if from_integer {
            (source, target)
        } else {
            (target, source)
        };
        let (bits, fmt) = {
            let types = f.types.borrow();
            let (TypeEntry::Int { bits }, TypeEntry::Float { fmt }) =
                (types.get(integer_ty), types.get(float_ty))
            else {
                return Err(IrError::Semantic(
                    "numeric conversion requires scalar integer and float".into(),
                ));
            };
            (*bits, *fmt)
        };
        // 计算规模沿用宽整数的限制；拒绝无法表示的格式，而非回落 f32/f64。
        let work_bits = bits
            .saturating_add(1)
            // 先在宽类型里校验总宽，避免外部构造的格式在 u16 加法中溢出。
            .max(1 + u32::from(fmt.exp_bits) + u32::from(fmt.mant_bits))
            .max(u32::from(fmt.exp_bits) + 2);
        if fmt.exp_bits < 2 || fmt.mant_bits == 0 || work_bits > super::wide_split::MAX_WIDE_BITS {
            return Err(super::wide_shape_unsupported(
                "数值转换格式或工作整数超过可表示范围",
            ));
        }
        let mut e = Emit::before(f, at);
        let work = e.f.types.int_ty(work_bits);
        let signed = matches!(
            d.opcode,
            Opcode::Sitofp | Opcode::Fptosi | Opcode::FptosiSat
        );
        let value = if from_integer {
            from_integer::lower(&mut e, *input, target, work, fmt, signed)
        } else {
            to_integer::lower(&mut e, *input, target, work, fmt, bits, signed)
        };
        e.f.replace_all_uses(*output, value);
        e.f.tombstone_inst(at);
    }
    Ok(IrSize::of(f).delta_to(before, false))
}
