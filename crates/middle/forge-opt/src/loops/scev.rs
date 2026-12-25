//! 轻量 SCEV（Scalar Evolution）归纳变量分析（Phase 2）。
//!
//! 识别自然循环中满足仿射递推 `iv = {start, +, step}<header>` 的归纳变量，
//! 并提供基础的常量步长查询与乘法强度削减辅助（`ScevStrengthReducePass`）。

use crate::{OptimizationPass, PassResult};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

/// 仿射归纳变量描述：`value(k) = start + k * step`（以 `header` 循环迭代计）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddRec {
    pub header: Block,
    pub iv_param: Value,
    pub start: Value,
    pub step: i64,
    pub ty: TypeId,
}

/// 分析函数内自然循环的全部基本仿射归纳变量。
pub fn analyze_add_recs(func: &Function) -> SecondaryMap<Value, AddRec> {
    let mut out = SecondaryMap::new();
    let loops = func.loop_forest();
    let preds = func.predecessors();

    for lp in loops.all_loops() {
        let header = lp.header;
        let Some(hdata) = func.dfg.block_opt(header) else {
            continue;
        };
        if hdata.param_values.is_empty() {
            continue;
        }
        let Some(p_list) = preds.get(header) else {
            continue;
        };
        let mut preheaders = Vec::new();
        let mut latches = Vec::new();
        for &p in p_list {
            if lp.blocks.contains(&p) {
                latches.push(p);
            } else {
                preheaders.push(p);
            }
        }
        if preheaders.len() != 1 || latches.len() != 1 {
            continue;
        }
        let preheader = preheaders[0];
        let latch = latches[0];
        let Some(init_args) = edge_args(func, preheader, header) else {
            continue;
        };
        let Some(latch_args) = edge_args(func, latch, header) else {
            continue;
        };
        for (idx, &param) in hdata.param_values.iter().enumerate() {
            let (Some(&start), Some(&next_val)) = (init_args.get(idx), latch_args.get(idx)) else {
                continue;
            };
            let Some(ty) = func.dfg.value_type(param) else {
                continue;
            };
            if let Some(step) = match_affine_step(func, next_val, param) {
                out.insert(
                    param,
                    AddRec {
                        header,
                        iv_param: param,
                        start,
                        step,
                        ty,
                    },
                );
            }
        }
    }
    out
}

fn edge_args(func: &Function, from: Block, to: Block) -> Option<Vec<Value>> {
    match func.dfg.term_kind(from)? {
        TermKind::Jump => {
            let (target, args) = func.dfg.term_jump(from)?;
            (target == to).then(|| args.to_vec())
        }
        TermKind::Branch => {
            let (_, tb, ta, fb, fa) = func.dfg.term_branch(from)?;
            if tb == to && fb != to {
                Some(ta.to_vec())
            } else if fb == to && tb != to {
                Some(fa.to_vec())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn match_affine_step(func: &Function, next_val: Value, iv: Value) -> Option<i64> {
    let ValueDef::Inst(ii, 0) = *func.dfg.value_def(next_val)? else {
        return None;
    };
    let inst = func.dfg.inst_data(ii);
    if inst.operands.len() != 2 {
        return None;
    }
    match inst.opcode {
        Opcode::Iadd => {
            if inst.operands[0] == iv {
                const_i64(func, inst.operands[1])
            } else if inst.operands[1] == iv {
                const_i64(func, inst.operands[0])
            } else {
                None
            }
        }
        Opcode::Isub if inst.operands[0] == iv => {
            const_i64(func, inst.operands[1]).and_then(|c| c.checked_neg())
        }
        _ => None,
    }
}

fn const_i64(func: &Function, v: Value) -> Option<i64> {
    let ValueDef::Inst(ii, 0) = *func.dfg.value_def(v)? else {
        return None;
    };
    let inst = func.dfg.inst_data(ii);
    if inst.opcode != Opcode::Iconst {
        return None;
    }
    let cid = inst.immediates.first().and_then(|i| i.as_const())?;
    func.constants.as_i64(cid)
}

/// SCEV 强度削减通道（把归纳变量的 2 的幂乘法降为左移，消除循环内高延迟乘法）。
#[derive(Default)]
pub struct ScevStrengthReducePass;

impl ScevStrengthReducePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for ScevStrengthReducePass {
    fn name(&self) -> &'static str {
        "scev-lsr"
    }

    fn description(&self) -> &'static str {
        "SCEV-based induction variable strength reduction"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        let add_recs = analyze_add_recs(func);
        if add_recs.is_empty() {
            return Ok(PassResult::default());
        }
        let mut to_shift: Vec<(Inst, Value, u32, TypeId)> = Vec::new();
        for (_, bdata) in func.dfg.blocks() {
            for &ii in &bdata.inst_order {
                let inst = func.dfg.inst_data(ii);
                if inst.opcode != Opcode::Imul || inst.operands.len() != 2 {
                    continue;
                }
                let Some(&res) = inst.results.first() else {
                    continue;
                };
                let Some(ty) = func.dfg.value_type(res) else {
                    continue;
                };
                let pair = if add_recs.get(inst.operands[0]).is_some() {
                    const_i64(func, inst.operands[1]).map(|c| (inst.operands[0], c))
                } else if add_recs.get(inst.operands[1]).is_some() {
                    const_i64(func, inst.operands[0]).map(|c| (inst.operands[1], c))
                } else {
                    None
                };
                if let Some((iv, c)) = pair
                    && c > 1
                    && (c as u64).is_power_of_two()
                {
                    to_shift.push((ii, iv, (c as u64).trailing_zeros(), ty));
                }
            }
        }
        let mut result = PassResult::default();
        for (ii, iv, shift_amt, ty) in to_shift {
            let block = func.dfg.inst_data(ii).block;
            let bw = func.types.scalar_bits(ty).unwrap_or(64);
            let cid = func.constants.intern_int(i128::from(shift_amt), bw);
            let c_inst = func.make_inst(
                Opcode::Iconst,
                block,
                smallvec::SmallVec::new(),
                smallvec::smallvec![Immediate::Const(cid)],
                &[ty],
                InstFlags::empty(),
            );
            let c_val = func.dfg.inst_data(c_inst).results[0];
            let shl_inst = func.make_inst(
                Opcode::Ishl,
                block,
                smallvec::smallvec![iv, c_val],
                smallvec::SmallVec::new(),
                &[ty],
                InstFlags::empty(),
            );
            let shl_val = func.dfg.inst_data(shl_inst).results[0];
            // `make_inst` 已将 c_inst 和 shl_inst 推入块尾，先剥离再插到原 `ii` 之前。
            let order = &mut func.dfg.block_mut(block).inst_order;
            if order.len() >= 2 && order[order.len() - 2..] == [c_inst, shl_inst] {
                order.truncate(order.len() - 2);
            }
            if let Some(pos) = order.iter().position(|&x| x == ii) {
                order.insert(pos, c_inst);
                order.insert(pos + 1, shl_inst);
            } else {
                order.push(c_inst);
                order.push(shl_inst);
            }
            func.replace_all_uses_and_kill(ii, &[shl_val]);
            result.changed = true;
            result.instructions_added += 2;
            result.instructions_removed += 1;
        }
        if result.changed {
            func.analysis_mut().invalidate();
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_loop_add_rec_and_reduces_mul() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("scev_loop", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let (hdr, hparams) =
            fb.create_block_with_params(&[(TypeId::I64, "i"), (TypeId::I64, "acc")]);
        let exit = fb.create_block();
        fb.switch_to_block(entry);
        let zero = fb.const_int(0, TypeId::I64);
        fb.jump(hdr, &[zero, zero]);
        fb.switch_to_block(hdr);
        let eight = fb.const_int(8, TypeId::I64);
        let scaled = fb.imul(hparams[0], eight);
        let acc_next = fb.iadd(hparams[1], scaled);
        let one = fb.const_int(1, TypeId::I64);
        let i_next = fb.iadd(hparams[0], one);
        let cond = fb.icmp(IntCC::Slt, i_next, params[0]);
        fb.branch(cond, hdr, &[i_next, acc_next], exit, &[]);
        fb.switch_to_block(exit);
        fb.ret(&[acc_next]);
        let mut func = fb.finish().unwrap();

        let recs = analyze_add_recs(&func);
        assert_eq!(recs.get(hparams[0]).map(|r| r.step), Some(1));

        let res = ScevStrengthReducePass::new()
            .run_on_function(&mut func)
            .unwrap();
        assert!(res.changed);
    }
}
