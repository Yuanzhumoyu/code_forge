//! 在源类型上表达选择语义，再由整数比较、转换和拆肢处理实际机器宽度。
use super::emit::Emit;
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;

#[cfg(test)]
mod tests;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Smin
            | Opcode::Smax
            | Opcode::Umin
            | Opcode::Umax
            | Opcode::Abs
            | Opcode::IsNull
            | Opcode::IsNotNull
            | Opcode::Freeze
    )
}

pub(crate) struct ScalarSelectPass;
impl<M: TargetMachine> LegalizePass<M> for ScalarSelectPass {
    fn name(&self) -> &'static str {
        "scalar-select"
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
        .filter(|(_, i)| !i.is_tombstone() && handles(i.opcode))
        .map(|(id, _)| id)
        .collect();
    for at in jobs {
        let d = f.dfg.inst_data(at).clone();
        let binary = matches!(
            d.opcode,
            Opcode::Smin | Opcode::Smax | Opcode::Umin | Opcode::Umax
        );
        if d.operands.len() != if binary { 2 } else { 1 } || d.results.len() != 1 {
            return Err(IrError::Semantic(format!(
                "{:?}: invalid operand/result count",
                d.opcode
            )));
        }
        let input = d.operands[0];
        let output = d.results[0];
        let ty = f
            .dfg
            .value_type(input)
            .ok_or_else(|| IrError::Semantic("untyped scalar input".into()))?;
        let output_ty = f.dfg.value_type(output);
        let pointer = matches!(d.opcode, Opcode::IsNull | Opcode::IsNotNull);
        {
            let types = f.types.borrow();
            let valid = if pointer {
                types.is_ptr(ty) && output_ty == Some(TypeId::BOOL)
            } else {
                output_ty == Some(ty)
                    && (d.opcode == Opcode::Freeze || types.is_int(ty))
                    && (!binary || f.dfg.value_type(d.operands[1]) == Some(ty))
            };
            if !valid {
                return Err(IrError::Semantic(format!(
                    "{:?}: invalid scalar types",
                    d.opcode
                )));
            }
        }
        let mut e = Emit::before(f, at);
        let value = match d.opcode {
            Opcode::Smin | Opcode::Smax | Opcode::Umin | Opcode::Umax => {
                let cc = match d.opcode {
                    Opcode::Smin => IntCC::Slt,
                    Opcode::Smax => IntCC::Sgt,
                    Opcode::Umin => IntCC::Ult,
                    Opcode::Umax => IntCC::Ugt,
                    _ => unreachable!(),
                };
                let other = d.operands[1];
                let choose = e.compare(cc, input, other);
                e.select(choose, input, other, ty)
            }
            Opcode::Abs => {
                let zero = e.constant(0, ty);
                let negative = e.compare(IntCC::Slt, input, zero);
                // 减法仍在源位宽环绕：i1 的 -1、任意宽 INT_MIN 均返回自身。
                let negated = e.binary(Opcode::Isub, zero, input, ty);
                e.select(negative, negated, input, ty)
            }
            Opcode::IsNull | Opcode::IsNotNull => {
                // 地址空间可有不同指针宽度；不读取地址，也不借用算术肢或宿主宽度。
                let bits = e.f.types.scalar_bits(ty).expect("validated pointer width");
                let integer = e.f.types.int_ty(bits);
                let address = e.value(
                    Opcode::Ptrtoint,
                    &[input],
                    &[Immediate::Type(integer)],
                    integer,
                );
                let zero = e.constant(0, integer);
                let cc = if d.opcode == Opcode::IsNull {
                    IntCC::Eq
                } else {
                    IntCC::Ne
                };
                e.compare(cc, address, zero)
            }
            Opcode::Freeze => {
                // 优化已经结束；机器级 undef/poison 采用确定的代表值。
                // 同一 SSA 定义交给所有使用点，不再为每个后端重复声明一次搬移规则。
                input
            }
            _ => unreachable!(),
        };
        e.f.replace_all_uses(output, value);
        e.f.tombstone_inst(at);
    }
    Ok(IrSize::of(f).delta_to(before, false))
}
