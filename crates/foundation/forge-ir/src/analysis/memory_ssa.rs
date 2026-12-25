//! MemorySSA — 稀疏内存依赖 SSA 表示（Phase 2，对标 LLVM MemorySSA）。
//!
//! 为每条读/写/屏障内存指令建立稀疏 def-use 链（`LiveOnEntry` / `Def` / `Use` / `Phi`），
//! 使 GVN、Store-to-Load 转发、DSE 与 LICM 能沿 `clobbering_access` 在近 O(1) 内找到
//! 真正可能别名或产生排序屏障的最近定义，替代各 pass 重复的 O(N²) 线性回扫。

use crate::analysis::alias::{AliasAnalysis, AliasResult, MemoryAccess, MemoryEffects};
use crate::entity::map::SecondaryMap;
use crate::entity::{Block, Inst};
use crate::ir::function::Function;
use std::collections::{HashMap, VecDeque};

/// MemorySSA 节点句柄（稠密索引，0 恒为 `LiveOnEntry`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MemoryAccessId(pub u32);

impl MemoryAccessId {
    /// 函数入口初始内存状态。
    pub const LIVE_ON_ENTRY: Self = Self(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// MemorySSA 节点种类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryNode {
    /// 函数入口内存（所有未被覆盖的读最终追溯至此）。
    LiveOnEntry,
    /// 产生或可能改变内存状态/顺序的指令（store、call、atomic、fence、volatile 等）。
    Def {
        block: Block,
        inst: Inst,
        defining: MemoryAccessId,
    },
    /// 纯内存读取指令（普通 load）。
    Use {
        block: Block,
        inst: Inst,
        defining: MemoryAccessId,
    },
    /// 控制流汇合点处的内存版本合并。
    Phi {
        block: Block,
        incoming: Vec<(Block, MemoryAccessId)>,
    },
}

impl MemoryNode {
    pub fn block(&self) -> Option<Block> {
        match self {
            Self::LiveOnEntry => None,
            Self::Def { block, .. } | Self::Use { block, .. } | Self::Phi { block, .. } => {
                Some(*block)
            }
        }
    }

    pub fn inst(&self) -> Option<Inst> {
        match self {
            Self::Def { inst, .. } | Self::Use { inst, .. } => Some(*inst),
            Self::LiveOnEntry | Self::Phi { .. } => None,
        }
    }
}

/// 函数级 MemorySSA 图。
#[derive(Clone, Debug)]
pub struct MemorySsa {
    nodes: Vec<MemoryNode>,
    inst_to_access: SecondaryMap<Inst, MemoryAccessId>,
    block_phi: SecondaryMap<Block, MemoryAccessId>,
    block_live_out: SecondaryMap<Block, MemoryAccessId>,
}

impl MemorySsa {
    /// 为 `func` 构建完整 MemorySSA（按支配边界放置 MemoryPhi，支配树前序重命名）。
    pub fn build(func: &Function) -> Self {
        let mut nodes = vec![MemoryNode::LiveOnEntry];
        let mut inst_to_access = SecondaryMap::new();
        let mut block_phi = SecondaryMap::new();
        let mut block_live_out = SecondaryMap::new();

        let Some(entry) = func.entry_block else {
            return Self {
                nodes,
                inst_to_access,
                block_phi,
                block_live_out,
            };
        };

        let dom = func.dominator_tree();
        let preds = func.predecessors();
        let block_count = func.dfg.block_count();

        // 1. 识别所有包含内存写/屏障定义的块，计算迭代支配边界并放置 MemoryPhi。
        let mut def_blocks: Vec<Block> = Vec::new();
        let mut has_def: SecondaryMap<Block, bool> = SecondaryMap::new();
        for (block, bdata) in func.dfg.blocks() {
            for inst_id in bdata
                .inst_order
                .iter()
                .copied()
                .chain(func.dfg.block_terminator(block))
            {
                let inst = func.dfg.inst_data(inst_id);
                let eff = MemoryEffects::of(inst);
                if eff.writes || eff.ordered {
                    if !has_def.get(block).copied().unwrap_or(false) {
                        has_def.insert(block, true);
                        def_blocks.push(block);
                    }
                    break;
                }
            }
        }

        // 构造支配边界（仅对可达块）。
        let mut df: SecondaryMap<Block, Vec<Block>> = SecondaryMap::new();
        for (block, _) in func.dfg.blocks() {
            let Some(p_list) = preds.get(block) else {
                continue;
            };
            if p_list.len() < 2 {
                continue;
            }
            let Some(idom_b) = dom.idom(block) else {
                continue;
            };
            for &p in p_list {
                let mut runner = p;
                let mut guard = 0usize;
                while runner != idom_b && guard <= block_count {
                    guard += 1;
                    let list = df.get_mut_or_default(runner);
                    if !list.contains(&block) {
                        list.push(block);
                    }
                    let Some(next) = dom.idom(runner) else {
                        break;
                    };
                    if next == runner {
                        break;
                    }
                    runner = next;
                }
            }
        }

        let mut worklist: VecDeque<Block> = def_blocks.into_iter().collect();
        let mut in_worklist: SecondaryMap<Block, bool> = has_def.clone();
        while let Some(b) = worklist.pop_front() {
            let Some(frontier) = df.get(b) else {
                continue;
            };
            for &y in frontier {
                if block_phi.get(y).is_none() {
                    let id = MemoryAccessId(nodes.len() as u32);
                    nodes.push(MemoryNode::Phi {
                        block: y,
                        incoming: Vec::new(),
                    });
                    block_phi.insert(y, id);
                    if !in_worklist.get(y).copied().unwrap_or(false) {
                        in_worklist.insert(y, true);
                        worklist.push_back(y);
                    }
                }
            }
        }

        // 2. 构建支配树子节点表，做前序遍历重命名，确保支配者先于被支配者定义。
        let mut dom_children: SecondaryMap<Block, Vec<Block>> = SecondaryMap::new();
        for (block, _) in func.dfg.blocks() {
            if block != entry
                && let Some(parent) = dom.idom(block)
            {
                dom_children.get_mut_or_default(parent).push(block);
            }
        }

        let mut stack: Vec<MemoryAccessId> = vec![MemoryAccessId::LIVE_ON_ENTRY];
        enum Frame {
            Enter(Block),
            Leave(usize),
        }
        let mut dfs = vec![Frame::Enter(entry)];
        while let Some(frame) = dfs.pop() {
            match frame {
                Frame::Leave(saved_len) => stack.truncate(saved_len),
                Frame::Enter(block) => {
                    let saved_len = stack.len();
                    dfs.push(Frame::Leave(saved_len));

                    if let Some(&phi_id) = block_phi.get(block) {
                        stack.push(phi_id);
                    }

                    if let Some(bdata) = func.dfg.block_opt(block) {
                        for inst_id in bdata
                            .inst_order
                            .iter()
                            .copied()
                            .chain(func.dfg.block_terminator(block))
                        {
                            let inst = func.dfg.inst_data(inst_id);
                            let eff = MemoryEffects::of(inst);
                            let current = *stack.last().unwrap_or(&MemoryAccessId::LIVE_ON_ENTRY);
                            if eff.writes || eff.ordered {
                                let id = MemoryAccessId(nodes.len() as u32);
                                nodes.push(MemoryNode::Def {
                                    block,
                                    inst: inst_id,
                                    defining: current,
                                });
                                inst_to_access.insert(inst_id, id);
                                stack.push(id);
                            } else if eff.reads {
                                let id = MemoryAccessId(nodes.len() as u32);
                                nodes.push(MemoryNode::Use {
                                    block,
                                    inst: inst_id,
                                    defining: current,
                                });
                                inst_to_access.insert(inst_id, id);
                            }
                        }
                    }

                    let out_def = *stack.last().unwrap_or(&MemoryAccessId::LIVE_ON_ENTRY);
                    block_live_out.insert(block, out_def);

                    if let Some(children) = dom_children.get(block) {
                        for &child in children.iter().rev() {
                            dfs.push(Frame::Enter(child));
                        }
                    }
                }
            }
        }

        // 3. 回填所有 MemoryPhi 的前驱入口版本。
        for (block, _) in func.dfg.blocks() {
            let Some(&phi_id) = block_phi.get(block) else {
                continue;
            };
            let mut incoming = Vec::new();
            if let Some(p_list) = preds.get(block) {
                for &p in p_list {
                    let ver = block_live_out
                        .get(p)
                        .copied()
                        .unwrap_or(MemoryAccessId::LIVE_ON_ENTRY);
                    incoming.push((p, ver));
                }
            }
            if let MemoryNode::Phi {
                incoming: ref mut slot,
                ..
            } = nodes[phi_id.index()]
            {
                *slot = incoming;
            }
        }

        Self {
            nodes,
            inst_to_access,
            block_phi,
            block_live_out,
        }
    }

    /// 按节点 ID 查询节点。
    pub fn node(&self, id: MemoryAccessId) -> &MemoryNode {
        &self.nodes[id.index()]
    }

    /// 查询指令对应的 MemorySSA 节点。
    pub fn access_of(&self, inst: Inst) -> Option<MemoryAccessId> {
        self.inst_to_access.get(inst).copied()
    }

    /// 查询基本块入口的 MemoryPhi（若有）。
    pub fn block_phi(&self, block: Block) -> Option<MemoryAccessId> {
        self.block_phi.get(block).copied()
    }

    /// 查询基本块出口的最终内存版本。
    pub fn block_live_out(&self, block: Block) -> MemoryAccessId {
        self.block_live_out
            .get(block)
            .copied()
            .unwrap_or(MemoryAccessId::LIVE_ON_ENTRY)
    }

    /// 沿定义链向上游走，返回第一个可能别名或阻断 `access`（如 `load`）的 clobbering 节点。
    ///
    /// 保证在不超过 `step_limit` 步内终止；遇到 `MemoryPhi` 时，若所有分支回溯到的
    /// clobbering 节点一致则继续穿透，否则停在 `Phi` 处（保守安全）。
    pub fn clobbering_access(
        &self,
        func: &Function,
        aa: &AliasAnalysis,
        load_inst: Inst,
        step_limit: usize,
    ) -> MemoryAccessId {
        let Some(start_id) = self.access_of(load_inst) else {
            return MemoryAccessId::LIVE_ON_ENTRY;
        };
        let inst_data = func.dfg.inst_data(load_inst);
        let Some(query_access) = aa.access(func, inst_data) else {
            return start_id;
        };
        if query_access.effects.ordered {
            return start_id;
        }
        let first_def = match self.node(start_id) {
            MemoryNode::Use { defining, .. } | MemoryNode::Def { defining, .. } => *defining,
            _ => return start_id,
        };
        self.walk_clobber(func, aa, &query_access, first_def, step_limit)
    }

    fn walk_clobber(
        &self,
        func: &Function,
        aa: &AliasAnalysis,
        query: &MemoryAccess,
        mut cur: MemoryAccessId,
        step_limit: usize,
    ) -> MemoryAccessId {
        let mut visited: HashMap<MemoryAccessId, ()> = HashMap::new();
        for _ in 0..step_limit {
            if cur == MemoryAccessId::LIVE_ON_ENTRY || visited.insert(cur, ()).is_some() {
                return cur;
            }
            match self.node(cur) {
                MemoryNode::LiveOnEntry => return cur,
                MemoryNode::Use { defining, .. } => {
                    cur = *defining;
                }
                MemoryNode::Def { inst, defining, .. } => {
                    let def_inst = func.dfg.inst_data(*inst);
                    let def_eff = MemoryEffects::of(def_inst);
                    if def_eff.ordered {
                        return cur;
                    }
                    let Some(def_access) = aa.access(func, def_inst) else {
                        return cur;
                    };
                    match query.region.alias(def_access.region) {
                        AliasResult::NoAlias => {
                            cur = *defining;
                        }
                        AliasResult::MayAlias | AliasResult::MustAlias => return cur,
                    }
                }
                MemoryNode::Phi { incoming, .. } => {
                    // 若所有前驱版本完全相同（自环除外），可穿透平凡 Phi。
                    let mut unique: Option<MemoryAccessId> = None;
                    let mut trivial = true;
                    for &(_, inc) in incoming {
                        if inc == cur {
                            continue;
                        }
                        match unique {
                            None => unique = Some(inc),
                            Some(prev) if prev == inc => {}
                            Some(_) => {
                                trivial = false;
                                break;
                            }
                        }
                    }
                    if trivial && let Some(next) = unique {
                        cur = next;
                    } else {
                        return cur;
                    }
                }
            }
        }
        cur
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TypeId;
    use crate::ir::builder::FunctionBuilder;
    use crate::ir::types::{FunctionSignature, TypeContext};

    #[test]
    fn clobbering_access_skips_disjoint_alloca_store() {
        let sig = FunctionSignature::new(&[], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("mssa_disjoint", TypeContext::new(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let a = fb.alloca(TypeId::I64, 1);
        let b = fb.alloca(TypeId::I64, 1);
        let c1 = fb.const_int(42, TypeId::I64);
        let c2 = fb.const_int(99, TypeId::I64);
        fb.store(c1, a);
        fb.store(c2, b);
        let loaded = fb.load(a, TypeId::I64);
        fb.ret(&[loaded]);
        let func = fb.finish().unwrap();

        let mssa = MemorySsa::build(&func);
        let aa = AliasAnalysis::new();
        let load_inst = match func.dfg.value_def(loaded) {
            Some(crate::ir::dfg::ValueDef::Inst(ii, _)) => *ii,
            _ => panic!("load must be inst"),
        };
        let clobber = mssa.clobbering_access(&func, &aa, load_inst, 32);
        let clobber_inst = mssa.node(clobber).inst().expect("应命中 store a");
        let store_data = func.dfg.inst_data(clobber_inst);
        assert_eq!(store_data.opcode, crate::Opcode::Store);
        assert_eq!(
            store_data.operands[0], c1,
            "必须跳过不相交的 store b，直达 store a"
        );
    }
}
