//! 存储到装载转发（store-to-load forwarding）——别名驱动的冗余 load 消除。
//!
//! 同一块内或沿**唯一前驱直线链**向上回溯：若此前有同地址、同类型、非有序的
//! `Store`/`Fstore`，且中间没有可能别名的写入/有序屏障，则本次 `Load`/`Fload`
//! 的结果直接替换为该存储值。只有块只有唯一前驱、且前驱终结符是纯控制流
//! （Jump/Branch/Switch）时才跨块，因此存储值支配本次 load。
//! 地址相等由 `AliasAnalysis` 的 `MustAlias` 证明；可能别名一律停止扫描。
//! 只改值流，不删除 store（死 store 交给后续 DSE）。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;
use std::collections::HashSet;

#[derive(Default)]
pub struct StoreLoadForwardPass;

impl StoreLoadForwardPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for StoreLoadForwardPass {
    fn name(&self) -> &'static str {
        "store-load-forward"
    }

    fn description(&self) -> &'static str {
        "Forward loads from dominating stores with MustAlias proof along unique-predecessor chains"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        forward_store_loads(func)
    }
}

enum Scan {
    Found(Value),
    Blocked,
    Exhausted,
}

/// 预提取的块内写入/屏障指令 `(inst_order 下标, Inst)`；纯指令与普通读不改变
/// 存储可用性，反向扫描无需逐个经过它们（避免大函数上的二次方扫描）。
fn collect_writes(func: &Function) -> Vec<Vec<(usize, Inst)>> {
    let mut out = Vec::with_capacity(func.dfg.block_count());
    for bi in 0..func.dfg.block_count() {
        let block = Block::new(bi as u32);
        let mut writes = Vec::new();
        for (pos, &inst_id) in func.dfg.block(block).inst_order.iter().enumerate() {
            let inst = func.dfg.inst_data(inst_id);
            if inst.is_tombstone() {
                continue;
            }
            let effects = MemoryEffects::of(inst);
            if effects.writes || effects.ordered {
                writes.push((pos, inst_id));
            }
        }
        out.push(writes);
    }
    out
}

fn scan_writes(
    func: &Function,
    alias: &AliasAnalysis,
    region: MemoryRegion,
    load_ty: TypeId,
    writes: &[(usize, Inst)],
    before_pos: Option<usize>,
) -> Scan {
    for &(pos, inst_id) in writes.iter().rev() {
        if before_pos.is_some_and(|limit| pos >= limit) {
            continue;
        }
        let inst = func.dfg.inst_data(inst_id);
        let effects = MemoryEffects::of(inst);
        if effects.ordered {
            return Scan::Blocked;
        }
        if !effects.writes {
            continue;
        }
        let Some(access) = alias.access(func, inst) else {
            return Scan::Blocked;
        };
        match access.region.alias(region) {
            AliasResult::NoAlias => {}
            AliasResult::MustAlias => {
                if !matches!(inst.opcode, Opcode::Store | Opcode::Fstore) {
                    return Scan::Blocked;
                }
                let Some(&stored) = inst.operands.first() else {
                    return Scan::Blocked;
                };
                if func.dfg.value_type(stored) == Some(load_ty) {
                    return Scan::Found(stored);
                }
                return Scan::Blocked;
            }
            AliasResult::MayAlias => return Scan::Blocked,
        }
    }
    Scan::Exhausted
}

struct ForwardContext<'a> {
    func: &'a Function,
    alias: &'a AliasAnalysis,
    preds: &'a SecondaryMap<Block, Vec<Block>>,
    writes: &'a [Vec<(usize, Inst)>],
}

fn find_stored_value(
    ctx: &ForwardContext<'_>,
    block: Block,
    pos: usize,
    region: MemoryRegion,
    load_ty: TypeId,
) -> Option<Value> {
    let func = ctx.func;
    let alias = ctx.alias;
    let preds = ctx.preds;
    match scan_writes(
        func,
        alias,
        region,
        load_ty,
        &ctx.writes[block.index() as usize],
        Some(pos),
    ) {
        Scan::Found(v) => return Some(v),
        Scan::Blocked => return None,
        Scan::Exhausted => {}
    }
    let mut visited: HashSet<Block> = HashSet::new();
    visited.insert(block);
    let mut cur = block;
    while let Some(list) = preds.get(cur)
        && list.len() == 1
    {
        let pred = list[0];
        if !visited.insert(pred) {
            break;
        }
        if !matches!(
            func.dfg.term_kind(pred),
            Some(TermKind::Jump | TermKind::Branch | TermKind::Switch)
        ) {
            break;
        }
        match scan_writes(
            func,
            alias,
            region,
            load_ty,
            &ctx.writes[pred.index() as usize],
            None,
        ) {
            Scan::Found(v) => return Some(v),
            Scan::Blocked => return None,
            Scan::Exhausted => cur = pred,
        }
    }
    None
}

pub fn forward_store_loads(func: &mut Function) -> Result<PassResult, IrError> {
    let mut raw: SecondaryMap<Value, Value> = SecondaryMap::new();
    let alias = AliasAnalysis::new();
    let preds = func.predecessors().clone();
    let writes = collect_writes(func);
    let ctx = ForwardContext {
        func,
        alias: &alias,
        preds: &preds,
        writes: &writes,
    };
    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        let block = Block::new(bi as u32);
        let ids = func.dfg.block(block).inst_order.clone();
        for (pos, &inst_id) in ids.iter().enumerate() {
            let (load_val, load_ty, region) = {
                let inst = func.dfg.inst_data(inst_id);
                if inst.is_tombstone()
                    || !matches!(inst.opcode, Opcode::Load | Opcode::Fload)
                    || inst.operands.len() != 1
                {
                    continue;
                }
                let effects = MemoryEffects::of(inst);
                if effects.ordered || !effects.reads {
                    continue;
                }
                let Some(&rv) = inst.results.first() else {
                    continue;
                };
                let Some(ty) = func.dfg.value_type(rv) else {
                    continue;
                };
                let Some(access) = alias.access(func, inst) else {
                    continue;
                };
                (rv, ty, access.region)
            };
            if raw.contains_key(load_val) {
                continue;
            }
            if let Some(stored) = find_stored_value(&ctx, block, pos, region, load_ty)
                && stored != load_val
            {
                raw.insert(load_val, stored);
            }
        }
    }
    if raw.is_empty() {
        return Ok(PassResult::default());
    }

    // 处理链式转发（load A -> load B -> store value），并跳过自环/环。
    let mut resolved: SecondaryMap<Value, Value> = SecondaryMap::new();
    for (from, &to) in raw.iter() {
        let mut cur = to;
        let mut steps = 0usize;
        let mut cyclic = false;
        while let Some(&next) = raw.get(cur) {
            if next == cur || steps > raw.len() {
                cyclic = true;
                break;
            }
            cur = next;
            steps += 1;
        }
        if !cyclic && cur != from {
            resolved.insert(from, cur);
        }
    }

    let mut result = PassResult::default();
    for (load_val, &target) in resolved.iter() {
        let Some(ValueDef::Inst(inst_id, 0)) = func.dfg.value_def(load_val).copied() else {
            continue;
        };
        if func.dfg.inst_data(inst_id).is_tombstone() {
            continue;
        }
        func.replace_all_uses(load_val, target);
        func.kill_inst(inst_id);
        result.instructions_removed += 1;
        result.changed = true;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_load_from_same_block_store() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("slf_same", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let x = b.const_int(42i64, TypeId::I64);
        b.store(x, p[0]);
        let y = b.load(p[0], TypeId::I64);
        b.ret(&[y]);
        let mut f = b.finish().unwrap();
        let r = forward_store_loads(&mut f).unwrap();
        assert!(r.changed);
        let ret_vals = f.dfg.term_return_values(entry).unwrap();
        assert_eq!(ret_vals, &[x]);
        let loads = f
            .dfg
            .insts()
            .filter(|(_, i)| !i.is_tombstone() && i.opcode == Opcode::Load)
            .count();
        assert_eq!(loads, 0);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    #[test]
    fn forwards_load_across_unique_predecessor_chain() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("slf_chain", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        let next = b.create_block();
        b.switch_to_block(entry);
        let x = b.const_int(7i64, TypeId::I64);
        b.store(x, p[0]);
        b.jump(next, &[]);
        b.switch_to_block(next);
        let y = b.load(p[0], TypeId::I64);
        b.ret(&[y]);
        let mut f = b.finish().unwrap();
        let r = forward_store_loads(&mut f).unwrap();
        assert!(r.changed);
        let ret_vals = f.dfg.term_return_values(next).unwrap();
        assert_eq!(ret_vals, &[x]);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    #[test]
    fn does_not_forward_across_overwriting_store() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("slf_overwrite", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let x = b.const_int(1i64, TypeId::I64);
        let z = b.const_int(2i64, TypeId::I64);
        b.store(x, p[0]);
        b.store(z, p[0]);
        let y = b.load(p[0], TypeId::I64);
        b.ret(&[y]);
        let mut f = b.finish().unwrap();
        let r = forward_store_loads(&mut f).unwrap();
        assert!(r.changed);
        let ret_vals = f.dfg.term_return_values(entry).unwrap();
        assert_eq!(ret_vals, &[z]);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
