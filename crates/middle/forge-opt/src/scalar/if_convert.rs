//! 同目标条件分支转 Select（if-conversion 的一种）。
//!
//! `br cond, t(args_a), t(args_b)`（两目标相同、实参不同）只做一次按条件的
//! 操作数选择；改写成 `select cond, arg_a, arg_b` + `jmp t`，消除不可预测的
//! 分支并让后续 GVN/窥孔/后端 CMOV 继续优化。

use crate::{OptimizationPass, PassResult};
use forge_ir::*;

#[derive(Default)]
pub struct IfConvertPass;

impl IfConvertPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for IfConvertPass {
    fn name(&self) -> &'static str {
        "if-convert"
    }

    fn description(&self) -> &'static str {
        "Convert same-target conditional branches with differing arguments into select + jump"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        convert_same_target_branches(func)
    }
}

pub fn convert_same_target_branches(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        let block = Block::new(bi as u32);
        let Some((cond, yes, yes_args, no, no_args)) = func.dfg.term_branch(block) else {
            continue;
        };
        if yes != no
            || yes_args.len() != no_args.len()
            || yes_args == no_args
            || func.dfg.value_type(cond) != Some(TypeId::BOOL)
        {
            continue;
        }
        let yes_args = yes_args.to_vec();
        let no_args = no_args.to_vec();
        // 先整体校验类型，避免只改一半分支造成不可验证的 IR。
        let mut arg_tys = Vec::with_capacity(yes_args.len());
        let mut valid = true;
        for (&a, &b) in yes_args.iter().zip(no_args.iter()) {
            let (Some(ta), Some(tb)) = (func.dfg.value_type(a), func.dfg.value_type(b)) else {
                valid = false;
                break;
            };
            if ta != tb {
                valid = false;
                break;
            }
            arg_tys.push(ta);
        }
        if !valid {
            continue;
        }
        let mut selected: Vec<Value> = Vec::with_capacity(yes_args.len());
        let mut changed = false;
        for ((a, b), ty) in yes_args.into_iter().zip(no_args).zip(arg_tys) {
            if a == b {
                selected.push(a);
                continue;
            }
            let sel = func.make_inst(
                Opcode::Select,
                block,
                smallvec::smallvec![cond, a, b],
                smallvec::SmallVec::new(),
                &[ty],
                InstFlags::NONE,
            );
            let value = func.dfg.inst_data(sel).results[0];
            selected.push(value);
            result.instructions_added += 1;
            changed = true;
        }
        if changed {
            func.jump(block, yes, &selected);
            result.changed = true;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_target_branch_with_args_becomes_select() {
        let sig = FunctionSignature::new(
            &[(TypeId::I64, "c"), (TypeId::I64, "x"), (TypeId::I64, "y")],
            &[TypeId::I64],
        );
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, p) = b.create_block_with_params(&[
            (TypeId::I64, "c"),
            (TypeId::I64, "x"),
            (TypeId::I64, "y"),
        ]);
        let (merge, mp) = b.create_block_with_tys(&[TypeId::I64]);
        b.switch_to_block(entry);
        let zero = b.const_int(0i64, TypeId::I64);
        let cond = b.icmp(IntCC::Ne, p[0], zero);
        b.branch(cond, merge, &[p[1]], merge, &[p[2]]);
        b.switch_to_block(merge);
        b.ret(&[mp[0]]);
        let mut f = b.finish().unwrap();
        let r = IfConvertPass::new().run_on_function(&mut f).unwrap();
        assert!(r.changed);
        let term = f.dfg.block_terminator(entry).unwrap();
        assert_eq!(f.dfg.inst_data(term).opcode, Opcode::Jmp);
        assert!(
            f.dfg
                .block(entry)
                .inst_order
                .iter()
                .any(|&id| { f.dfg.inst_data(id).opcode == Opcode::Select })
        );
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
