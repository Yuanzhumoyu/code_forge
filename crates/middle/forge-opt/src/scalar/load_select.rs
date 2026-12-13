//! 指向选择的冗余 load 转发：`load(select c, pA, pB)` → `select c, load(pA), load(pB)`。
//!
//! 先比较 `*pA`/`*pB` 再用 select 选指针加载的场景（排序网络的 compare-exchange）
//! 会重复读取同一对地址。若块内此前已有同类型、无写屏障的 `load pA` / `load pB`，
//! 直接把本次 load 就地改写为 Select（结果值保持不变），由后续 DCE 清掉死指针选择，
//! 并让 Select 融合模式继续处理新选择。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;

#[derive(Default)]
pub struct LoadSelectForwardPass;

impl LoadSelectForwardPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for LoadSelectForwardPass {
    fn name(&self) -> &'static str {
        "load-select-forward"
    }
    fn description(&self) -> &'static str {
        "Forward load through select of pointers when both addresses were just loaded"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        forward_load_selects(func)
    }
}

pub fn forward_load_selects(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        let block = Block::new(bi as u32);
        let ids = func.dfg.block(block).inst_order.clone();
        for (pos, &load_inst) in ids.iter().enumerate() {
            let (load_val, load_ty, addr) = {
                let inst = func.dfg.inst_data(load_inst);
                if inst.is_tombstone()
                    || inst.opcode != Opcode::Load
                    || inst.mem_flags != MemFlags::NONE
                    || inst.operands.len() != 1
                {
                    continue;
                }
                let Some(&rv) = inst.results.first() else {
                    continue;
                };
                let Some(ty) = func.dfg.value_type(rv) else {
                    continue;
                };
                (rv, ty, inst.operands[0])
            };
            let Some(ValueDef::Inst(sel_ii, 0)) = func.dfg.value_def(addr).copied() else {
                continue;
            };
            let (cond, pa, pb) = {
                let sel = func.dfg.inst_data(sel_ii);
                if sel.opcode != Opcode::Select || sel.block != block || sel.operands.len() != 3 {
                    continue;
                }
                (sel.operands[0], sel.operands[1], sel.operands[2])
            };
            if pa == pb {
                continue;
            }
            // 在本块内从当前 load 向前找两个地址的已有读取；遇到任何写/有序屏障即停。
            let mut found_a: Option<Value> = None;
            let mut found_b: Option<Value> = None;
            for &prev in ids[..pos].iter().rev() {
                let inst = func.dfg.inst_data(prev);
                if inst.is_tombstone() {
                    continue;
                }
                let effects = MemoryEffects::of(inst);
                if effects.writes || effects.ordered {
                    break;
                }
                if inst.opcode == Opcode::Load
                    && inst.mem_flags == MemFlags::NONE
                    && inst.operands.len() == 1
                {
                    let p = inst.operands[0];
                    let same_ty =
                        inst.results.first().and_then(|&v| func.dfg.value_type(v)) == Some(load_ty);
                    if same_ty && let Some(&v) = inst.results.first() {
                        if p == pa {
                            found_a.get_or_insert(v);
                        } else if p == pb {
                            found_b.get_or_insert(v);
                        }
                    }
                }
                if found_a.is_some() && found_b.is_some() {
                    break;
                }
            }
            let (Some(load_a), Some(load_b)) = (found_a, found_b) else {
                continue;
            };
            let _ = load_val;
            let inst = func.dfg.inst_mut(load_inst);
            inst.opcode = Opcode::Select;
            inst.operands = smallvec::smallvec![cond, load_a, load_b];
            inst.immediates.clear();
            inst.flags = InstFlags::NONE;
            inst.mem_flags = MemFlags::NONE;
            inst.call = None;
            func.refresh_inst_uses(load_inst);
            result.changed = true;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_through_select_reuses_prior_loads() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "a"), (TypeId::PTR, "b")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("fwd", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let va = b.load(p[0], TypeId::I64);
        let vb = b.load(p[1], TypeId::I64);
        let c = b.icmp(IntCC::Ult, va, vb);
        let sel = b.select(c, p[0], p[1]);
        let out = b.load(sel, TypeId::I64);
        b.ret(&[out]);
        let mut f = b.finish().unwrap();
        let r = forward_load_selects(&mut f).unwrap();
        assert!(r.changed);
        let ValueDef::Inst(out_inst, 0) = f.dfg.value_def(out).copied().unwrap() else {
            panic!("load result must stay an instruction result");
        };
        assert_eq!(f.dfg.inst_data(out_inst).opcode, Opcode::Select);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    #[test]
    fn both_swapped_pointer_select_loads_forward() {
        let sig = FunctionSignature::new(
            &[(TypeId::PTR, "a"), (TypeId::PTR, "b")],
            &[TypeId::I64, TypeId::I64],
        );
        let mut b = FunctionBuilder::new("fwd2", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let va = b.load(p[0], TypeId::I64);
        let vb = b.load(p[1], TypeId::I64);
        let c = b.icmp(IntCC::Ult, va, vb);
        let p1 = b.select(c, p[0], p[1]);
        let p2 = b.select(c, p[1], p[0]);
        let x = b.load(p2, TypeId::I64);
        let y = b.load(p1, TypeId::I64);
        b.ret(&[x, y]);
        let mut f = b.finish().unwrap();
        let r = forward_load_selects(&mut f).unwrap();
        assert!(r.changed);
        let loads = f
            .dfg
            .block(entry)
            .inst_order
            .iter()
            .filter(|&&i| f.dfg.inst_data(i).opcode == Opcode::Load)
            .count();
        assert_eq!(loads, 2, "both selected loads should become selects");
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
