//! 块参数仿射关系消元（Block Parameter Affine Elimination）。
//!
//! 若同一块的参数 `p_i`、`p_j` 在**每一条入边**上都满足
//! `arg_i = arg_j + d`（同一指针根 + 相同常量字节偏移差 `d`，`d != 0`），
//! 则进入该块时恒有 `p_i = p_j + d`。把使用较少的一个参数替换为
//! `gep p_other, d`（定义在块首，支配该参数的全部使用），随后删除该块参数：
//! 循环携带的冗余指针对（如 `right` 与 `gap`）只保留一个，同时让别名分析
//! 看到二者之间的常量偏移（相邻槽 store/load 可判 NoAlias）。

use crate::{OptimizationPass, PassResult};
use forge_ir::*;

#[derive(Default)]
pub struct BlockParamAffinePass;

impl BlockParamAffinePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for BlockParamAffinePass {
    fn name(&self) -> &'static str {
        "block-param-affine"
    }

    fn description(&self) -> &'static str {
        "Eliminate block parameters whose incoming edge arguments differ by a constant pointer offset"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        eliminate_affine_block_params(func)
    }
}

pub fn eliminate_affine_block_params(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let alias = AliasAnalysis::new();
    let preds = func.predecessors().clone();
    let block_count = func.dfg.block_count();

    for bi in 0..block_count {
        let block = Block::new(bi as u32);
        if block == func.entry() {
            continue;
        }
        // 同一块可能需要连续消元（例如三个参数两两成常量差）。
        loop {
            let pred_list = match preds.get(block) {
                Some(p) if !p.is_empty() => p.clone(),
                _ => break,
            };
            let params = func.dfg.block(block).param_values.clone();
            if params.len() < 2 {
                break;
            }
            let mut found: Option<(usize, usize, i64)> = None;
            'pairs: for i in 0..params.len() {
                for j in (i + 1)..params.len() {
                    let mut diff: Option<i64> = None;
                    let mut ok = true;
                    for &pred in &pred_list {
                        let edges = func.dfg.edge_args_to(pred, block);
                        if edges.is_empty() {
                            ok = false;
                            break;
                        }
                        for args in edges {
                            let (Some(&ai), Some(&aj)) = (args.get(i), args.get(j)) else {
                                ok = false;
                                break;
                            };
                            let a = alias.address(func, ai);
                            let b = alias.address(func, aj);
                            let (Some(ra), Some(rb), Some(oa), Some(ob)) =
                                (a.root, b.root, a.rel, b.rel)
                            else {
                                ok = false;
                                break;
                            };
                            if ra != rb {
                                ok = false;
                                break;
                            }
                            let Some(d) = oa.checked_sub(ob) else {
                                ok = false;
                                break;
                            };
                            match diff {
                                None => diff = Some(d),
                                Some(prev) if prev == d => {}
                                Some(_) => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if !ok {
                            break;
                        }
                    }
                    if ok && let Some(d) = diff.filter(|d| *d != 0) {
                        found = Some((i, j, d));
                        break 'pairs;
                    }
                }
            }
            let Some((i, j, diff)) = found else {
                break;
            };
            // 参数值满足 params[i] = params[j] + diff。替换使用次数较少的一侧，
            // 让剩余参数继续承接原有的 GEP 链。
            let uses_i = func.use_lists.uses(params[i]).len();
            let uses_j = func.use_lists.uses(params[j]).len();
            let (remove_idx, keep_idx, offset) = if uses_i <= uses_j {
                (i, j, diff)
            } else {
                (j, i, -diff)
            };
            let remove_val = params[remove_idx];
            let keep_val = params[keep_idx];
            let Some(ptr_ty) = func.dfg.value_type(remove_val) else {
                break;
            };

            let cid = func.constants.intern_int(i128::from(offset), 64);
            let const_inst = func.make_inst(
                Opcode::Iconst,
                block,
                smallvec::SmallVec::new(),
                smallvec::smallvec![Immediate::Const(cid)],
                &[TypeId::I64],
                InstFlags::NONE,
            );
            let const_val = func.dfg.inst_data(const_inst).results[0];
            let gep_inst = func.make_inst(
                Opcode::GetElementPtr,
                block,
                smallvec::smallvec![keep_val, const_val],
                smallvec::smallvec![Immediate::Type(TypeId::I8)],
                &[ptr_ty],
                InstFlags::NONE,
            );
            let gep_val = func.dfg.inst_data(gep_inst).results[0];
            // make_inst 追加到块尾；把新的一对指令挪到块首以保证支配全部使用。
            {
                let order = &mut func.dfg.block_mut(block).inst_order;
                if order.last() == Some(&gep_inst)
                    && order.len() >= 2
                    && order[order.len() - 2] == const_inst
                {
                    order.pop();
                    order.pop();
                    order.insert(0, const_inst);
                    order.insert(1, gep_inst);
                }
            }

            func.replace_all_uses(remove_val, gep_val);
            func.remove_block_param(block, remove_idx);
            result.instructions_added += 2;
            result.values_replaced += 1;
            result.changed = true;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_carried_adjacent_pointer_param_is_replaced_by_gep() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "base")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("affine", TypeContext::new(), sig);
        let (entry, ep) = b.create_entry_block();
        let (header, hp) = b.create_block_with_tys(&[TypeId::PTR, TypeId::PTR]);
        let (body, bp) = b.create_block_with_tys(&[TypeId::PTR]);
        b.switch_to_block(entry);
        let eight = b.const_int(8i64, TypeId::I64);
        let right0 = b.gep(ep[0], &[eight], TypeId::I8);
        b.jump(header, &[ep[0], right0]);
        b.switch_to_block(header);
        let remaining = b.load(hp[0], TypeId::I64);
        let next_in = b.gep(hp[1], &[eight], TypeId::I8);
        b.jump(body, &[next_in]);
        b.switch_to_block(body);
        let next_out = b.gep(bp[0], &[eight], TypeId::I8);
        let sum = b.iadd(remaining, remaining);
        b.jump(header, &[bp[0], next_out]);
        let mut f = b.finish().unwrap();
        let r = eliminate_affine_block_params(&mut f).unwrap();
        assert!(r.changed);
        assert_eq!(
            f.dfg.block_param_values(header).len(),
            1,
            "adjacent-pointer param should collapse"
        );
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let _ = sum;
    }
}
