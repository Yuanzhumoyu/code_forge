//! 内存到 SSA：先做按字节范围约束的块内转发，再提升未逃逸的独立 alloca。
//!
//! StackAddr 是帧内地址，不能当作独占对象删除。完整提升只接受入口块中
//! 一个固定类型元素的 alloca，且所有使用都是同类型、同端序、无序的直接访问。
//! 跨块使用活跃性和确定初始化数据流构造块参数，循环回边也显式传递值。

use crate::{OptimizationPass, PassResult};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use std::collections::HashSet;

/// 将精确匹配的读取转发为 SSA 值，并消除已证明独占且确定初始化的分配。
#[derive(Default)]
pub struct Mem2RegPass;

impl Mem2RegPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for Mem2RegPass {
    fn name(&self) -> &'static str {
        "mem2reg"
    }
    fn description(&self) -> &'static str {
        "Forward matching memory accesses and promote owned allocations to SSA"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        promote_to_ssa(func)
    }
}

/// 要求输入满足 IR 的类型、支配及 use-list 不变量。
///
/// 转发保留内存写入，因而适用于帧地址及可被外部观察的对象。完整提升另行证明所有权；
/// 未初始化路径和无法证明的访问保留在内存中，不创建 undef 或改变函数参数。
pub fn promote_to_ssa(func: &mut Function) -> Result<PassResult, IrError> {
    if func.dfg.block_count() == 0 {
        return Ok(PassResult::default());
    }
    let mut result = forward_local_loads(func);
    let reachable = reachable_blocks(func);
    let candidates: Vec<Inst> = func
        .dfg
        .block(func.entry())
        .inst_order
        .iter()
        .copied()
        .filter(|id| func.dfg.inst_data(*id).opcode == Opcode::Alloca)
        .collect();
    for allocation in candidates {
        if let Some(slot) = owned_slot(func, allocation, &reachable) {
            promote_owned_slot(func, &slot, &reachable, &mut result);
        }
    }
    Ok(result)
}

/// 同类型和相同端序的完整 store→load 才可转发；MayAlias 不是值相等的证明。
fn forward_local_loads(func: &mut Function) -> PassResult {
    let alias = AliasAnalysis::new();
    let mut replacements = Vec::new();
    for (_, block) in func.dfg.blocks() {
        let mut stores: Vec<(MemoryRegion, TypeId, MemFlags, Value)> = Vec::new();
        for &id in &block.inst_order {
            let inst = func.dfg.inst_data(id);
            let effects = MemoryEffects::of(inst);
            if effects.ordered {
                stores.clear();
                continue;
            }
            if !effects.reads && !effects.writes {
                continue;
            }
            let Some(access) = alias.access(func, inst) else {
                stores.clear();
                continue;
            };
            if effects.writes {
                stores.retain(|(region, ..)| region.alias(access.region) == AliasResult::NoAlias);
                if matches!(inst.opcode, Opcode::Store | Opcode::Fstore) {
                    let value = inst.operands[0];
                    stores.push((
                        access.region,
                        func.dfg.value_data(value).ty,
                        endian(inst.mem_flags),
                        value,
                    ));
                }
            } else if matches!(inst.opcode, Opcode::Load | Opcode::Fload) {
                let value = inst.results[0];
                let ty = func.dfg.value_data(value).ty;
                if let Some((.., stored)) = stores.iter().find(|(region, stored_ty, flags, _)| {
                    region.alias(access.region) == AliasResult::MustAlias
                        && *stored_ty == ty
                        && *flags == endian(inst.mem_flags)
                }) {
                    replacements.push((id, value, *stored));
                }
            }
        }
    }
    let count = replacements.len();
    replace_loads(func, &replacements);
    PassResult {
        instructions_removed: count,
        values_replaced: count,
        changed: count != 0,
        ..PassResult::default()
    }
}

/// 先闭合替换链，再统一 RAUW 和删除。编号不代表控制流顺序：某个 store 的值
/// 可能来自另一个待删 load，边实参也可能使用它。终值必须仍有活跃定义。
fn replace_loads(func: &mut Function, replacements: &[(Inst, Value, Value)]) {
    let mut forwarded: SecondaryMap<Value, Value> = SecondaryMap::new();
    for &(_, from, to) in replacements {
        forwarded.insert(from, to);
    }
    for &(_, from, _) in replacements {
        let mut path = Vec::new();
        let mut to = from;
        while let Some(&next) = forwarded.get(to) {
            path.push(to);
            // 合法 SSA 的依赖链在跨回边时终止于块参数，不会形成纯 load 替换环。
            assert!(
                path.len() <= replacements.len(),
                "cyclic load replacement in invalid SSA"
            );
            to = next;
        }
        for value in path {
            forwarded.insert(value, to);
        }
    }
    for &(_, from, _) in replacements {
        func.replace_all_uses(from, *forwarded.get(from).unwrap());
    }
    for &(id, _, _) in replacements {
        func.kill_inst(id);
    }
}

fn endian(flags: MemFlags) -> MemFlags {
    flags & (MemFlags::LITTLE_ENDIAN | MemFlags::BIG_ENDIAN)
}

/// 不逃逸且直接按一个类型访问的分配；不能从只出现 Load/Store opcode 推出不逃逸，
/// store 的值操作数若是该指针，就是把地址存到了别处。
struct OwnedSlot {
    allocation: Inst,
    ty: TypeId,
    loads: HashSet<Inst>,
    stores: HashSet<Inst>,
}

fn owned_slot(func: &Function, allocation: Inst, reachable: &HashSet<Block>) -> Option<OwnedSlot> {
    let inst = func.dfg.inst_data(allocation);
    let ptr = *inst.results.first()?;
    let info = AllocaInfo::decode(&inst.immediates).ok()?;
    if info.count != 1 || info.address_space != 0 {
        return None;
    }
    let ty = info.element;
    let alias = AliasAnalysis::new();
    let region = alias.region(func, ptr, ty);
    if !region.size.is_some_and(|size| size > 0) {
        return None;
    }
    // 原始帧地址及内联汇编能访问后端安排的帧区域；没有独占性就不删除分配。
    // 普通调用只能经逃逸指针访问此对象，下面的逐操作数检查会拒绝该情况。
    if func.dfg.insts().any(|(_, inst)| {
        matches!(
            inst.opcode,
            Opcode::StackAddr | Opcode::InlineAsm | Opcode::AsmBr
        )
    }) {
        return None;
    }
    let mut slot = OwnedSlot {
        allocation,
        ty,
        loads: HashSet::new(),
        stores: HashSet::new(),
    };
    let mut access_endian = None;
    for use_ in func.use_lists.uses(ptr) {
        let user = func.dfg.inst_data(use_.user);
        if !reachable.contains(&user.block) || MemoryEffects::of(user).ordered {
            return None;
        }
        let value = match (user.opcode, use_.operand_idx) {
            (Opcode::Load | Opcode::Fload, 0) => {
                slot.loads.insert(use_.user);
                *user.results.first()?
            }
            (Opcode::Store | Opcode::Fstore, 1) => {
                slot.stores.insert(use_.user);
                *user.operands.first()?
            }
            _ => return None,
        };
        if func.dfg.value_type(value)? != ty {
            return None;
        }
        let flags = endian(user.mem_flags);
        if access_endian.is_some_and(|previous| previous != flags) {
            return None;
        }
        access_endian = Some(flags);
    }
    Some(slot)
}

fn reachable_blocks(func: &Function) -> HashSet<Block> {
    let mut reachable = HashSet::new();
    let mut work = vec![func.entry()];
    while let Some(block) = work.pop() {
        if reachable.insert(block) {
            work.extend(func.dfg.block_successors(block));
        }
    }
    reachable
}

/// 初始化取所有前驱的交集；活跃性取后继的并集。先完成全部证明再修改 IR，
/// 任一可达路径读到未初始化值时保留原访问，不能用未来写入或任意常量填补。
fn promote_owned_slot(
    func: &mut Function,
    slot: &OwnedSlot,
    reachable: &HashSet<Block>,
    result: &mut PassResult,
) {
    let n = func.dfg.block_count();
    let entry = func.entry();
    let preds = func.predecessors();
    let mut defines = vec![false; n];
    let mut uses_before_def = vec![false; n];
    let mut last_store = vec![None; n];
    for &block in reachable {
        let i = block.index() as usize;
        for &id in &func.dfg.block(block).inst_order {
            if slot.loads.contains(&id) && !defines[i] {
                uses_before_def[i] = true;
            }
            if slot.stores.contains(&id) {
                defines[i] = true;
                last_store[i] = Some(func.dfg.inst_data(id).operands[0]);
            }
        }
    }
    // 必然初始化是 must 分析：从全集开始递减，入口强制未初始化。循环不能
    // 仅凭回边上的写入把首次迭代也判成已初始化。
    let mut initialized_in = vec![true; n];
    let mut initialized_out = vec![true; n];
    loop {
        let mut changed = false;
        for &block in reachable {
            let i = block.index() as usize;
            let incoming = block != entry
                && preds.get(block).is_some_and(|ps| {
                    ps.iter()
                        .filter(|p| reachable.contains(p))
                        .all(|p| initialized_out[p.index() as usize])
                });
            let outgoing = incoming || defines[i];
            changed |= initialized_in[i] != incoming || initialized_out[i] != outgoing;
            initialized_in[i] = incoming;
            initialized_out[i] = outgoing;
        }
        if !changed {
            break;
        }
    }
    if reachable
        .iter()
        .any(|b| uses_before_def[b.index() as usize] && !initialized_in[b.index() as usize])
    {
        return;
    }
    let mut live_in = uses_before_def;
    loop {
        let mut changed = false;
        for &block in reachable {
            let i = block.index() as usize;
            if !live_in[i]
                && !defines[i]
                && func
                    .dfg
                    .block_successors(block)
                    .iter()
                    .any(|b| live_in[b.index() as usize])
            {
                live_in[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // 所有活跃入口都建参数（非最小 phi），之后 coalesce 可折叠单前驱参数。
    // 不能给函数入口附加参数，也不能给不可达前驱猜测一个已初始化值。
    for &block in reachable {
        if live_in[block.index() as usize]
            && (block == entry
                || func.dfg.block_param_values(block).len() >= u16::MAX as usize
                || preds
                    .get(block)
                    .is_some_and(|ps| ps.iter().any(|p| !reachable.contains(p))))
        {
            return;
        }
    }
    let mut parameters: SecondaryMap<Block, Value> = SecondaryMap::new();
    // 按块编号创建，确保参数编号不受 HashSet 遍历顺序影响。
    for (i, &live) in live_in.iter().enumerate() {
        let block = Block::new(i as u32);
        if reachable.contains(&block) && live {
            let index = func.dfg.block_param_values(block).len();
            let value = func
                .dfg
                .make_value(slot.ty, ValueDef::Param(block, index as u16));
            let data = func.dfg.block_mut(block);
            data.params.push(slot.ty);
            data.param_values.push(value);
            parameters.insert(block, value);
        }
    }
    // 参数先建齐，再接回边；中间态不暴露给其它 pass 或校验器。
    for (block, _) in parameters.iter() {
        let mut unique_preds: Vec<Block> =
            preds.get(block).into_iter().flatten().copied().collect();
        // 重建终结符会分配指令编号；稳定顺序也保证输出不受哈希种子影响。
        unique_preds.sort_unstable_by_key(|pred| pred.index());
        unique_preds.dedup();
        for pred in unique_preds {
            let value = last_store[pred.index() as usize]
                .or_else(|| parameters.get(pred).copied())
                .expect("live initialized predecessor has an SSA value");
            append_edge_value(func, pred, block, value);
        }
    }
    let mut replacements = Vec::new();
    for i in 0..n {
        let block = Block::new(i as u32);
        if !reachable.contains(&block) {
            continue;
        }
        let mut current = parameters.get(block).copied();
        let ids = func.dfg.block(block).inst_order.clone();
        for id in ids {
            if slot.stores.contains(&id) {
                current = Some(func.dfg.inst_data(id).operands[0]);
            }
            if slot.loads.contains(&id) {
                let value = func.dfg.inst_data(id).results[0];
                replacements.push((
                    id,
                    value,
                    current.expect("load initialization proven before mutation"),
                ));
            }
        }
    }
    replace_loads(func, &replacements);
    result.values_replaced += replacements.len();
    result.instructions_removed += replacements.len() + slot.stores.len() + 1;
    result.changed = true;
    for id in slot.stores.iter().copied().chain([slot.allocation]) {
        func.kill_inst(id);
    }
}

/// 同一终结符可以有多条边指向同一块，且各边原有实参不同；逐边追加而非整体覆盖。
fn append_edge_value(func: &mut Function, pred: Block, target: Block, value: Value) {
    match func.dfg.term_kind(pred) {
        Some(TermKind::Jump) => {
            let (to, args) = func.dfg.term_jump(pred).unwrap();
            let mut args = args.to_vec();
            args.push(value);
            func.jump(pred, to, &args);
        }
        Some(TermKind::Branch) => {
            let (cond, yes, a, no, b) = func.dfg.term_branch(pred).unwrap();
            let mut a = a.to_vec();
            let mut b = b.to_vec();
            if yes == target {
                a.push(value);
            }
            if no == target {
                b.push(value);
            }
            func.branch(pred, cond, yes, &a, no, &b);
        }
        Some(TermKind::Switch) => {
            let view = func.dfg.term_switch(pred).unwrap();
            let disc = view.discriminant;
            let default = view.default_block;
            let mut args = view.default_args.to_vec();
            if default == target {
                args.push(value);
            }
            let cases: Vec<_> = view
                .cases
                .iter()
                .map(|case| {
                    let mut args = case.args.to_vec();
                    if case.target == target {
                        args.push(value);
                    }
                    (case.value, case.target, args)
                })
                .collect();
            let refs: Vec<_> = cases
                .iter()
                .map(|(key, to, args)| (*key, *to, args.as_slice()))
                .collect();
            func.switch(pred, disc, default, &args, &refs);
        }
        Some(TermKind::Invoke) => {
            let (callee, args, ty, normal, a, unwind, b) = func.dfg.term_invoke(pred).unwrap();
            let args = args.to_vec();
            let mut a = a.to_vec();
            let mut b = b.to_vec();
            if normal == target {
                a.push(value);
            }
            if unwind == target {
                b.push(value);
            }
            func.invoke(pred, callee, &args, ty, normal, &a, unwind, &b);
        }
        _ => unreachable!("predecessor must have an outgoing edge"),
    }
}
