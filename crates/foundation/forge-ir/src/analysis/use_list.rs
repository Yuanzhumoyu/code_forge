//! Use-List 系统 — 增量维护的 def-use 链。
//!
//! 每次 IR 修改 (append_inst, remove_inst, replace_operand) 自动更新，
//! 不再需要 `rebuild_use_lists()`。
//!
//! 终结符也是指令：条件、分支实参及返回值都按操作数槽位进入同一套 use-def。
//! 参照 [LLVM Use](https://github.com/llvm/llvm-project/blob/main/llvm/include/llvm/IR/Use.h)
//! 的双向使用边，值链和指令索引共同引用单一边槽；用索引代替裸指针，
//! 因而边池扩容和函数克隆不依赖地址稳定性。值侧遍历保留原登记顺序。

use crate::entity::map::SecondaryMap;
use crate::entity::{Block, Inst, Value};
use crate::error::IrError;
use crate::ir::dfg::DataFlowGraph;
use ahash::{AHashMap, AHashSet};
use std::num::NonZeroU32;

// ============================================================
// Use
// ============================================================

/// 单个使用点: 值 `value` 被指令 `user` 的第 `operand_idx` 个操作数引用。
///
/// v3 方案 S4 主体之前，宿主分「指令 / 块终结符」两类（`UseSite`）；终结符并入
/// 指令流之后只剩指令一类——终结符用值就是那条终结符指令的操作数
/// （编码约定见 `ops.toml` 的「终结符」节），所以本层不再有"两套宿主"。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Use {
    /// 被使用的值。
    pub value: Value,
    /// 使用该值的指令（终结符也是指令）。
    pub user: Inst,
    /// 在 `user.operands` 中的下标（终结符的规范序 = 操作数序）。
    pub operand_idx: u32,
}

// ============================================================
// UseLists
// ============================================================

/// Use-List 管理器 — 每个 Value 的所有使用点的集合。
///
/// 每条使用边只存一次，值侧链表与指令侧索引都引用同一边槽。
/// 值查询仍按 [`SecondaryMap`] 直取；刷新一条指令只摘除它自己的边，
/// 不扫描其他值或同值的其他使用者，值侧遍历保持登记顺序。
#[derive(Clone, Debug, Default)]
pub struct UseLists {
    values: SecondaryMap<Value, ValueUses>,
    // 此公开记录入口允许校验器接收坏指令句柄，稀疏索引不能按最大外部编号扩容。
    users: AHashMap<Inst, EdgeIndex>,
    edges: Vec<Option<UseEdge>>,
    free: Vec<EdgeIndex>,
}

/// 边属于 IR 容器索引域，与目标指针位宽无关；0 留给 Option，避免宿主 usize 的空值开销。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EdgeIndex(NonZeroU32);

impl EdgeIndex {
    fn new(index: usize) -> Self {
        Self(
            NonZeroU32::new(u32::try_from(index + 1).expect("IR use-edge capacity exceeded"))
                .unwrap(),
        )
    }

    fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

#[derive(Clone, Debug, Default)]
struct ValueUses {
    first: Option<EdgeIndex>,
    last: Option<EdgeIndex>,
    count: u32,
}

#[derive(Clone, Debug)]
struct UseEdge {
    data: Use,
    previous: Option<EdgeIndex>,
    next: Option<EdgeIndex>,
    // 两个维度各有独立链；指令索引只存链头，不为每条指令分配操作数数组。
    user_previous: Option<EdgeIndex>,
    user_next: Option<EdgeIndex>,
}

/// 某个值的只读使用边，保持登记顺序；长度直取，不为查询创建临时数组。
#[derive(Clone)]
pub struct Uses<'a> {
    owner: &'a UseLists,
    next: Option<EdgeIndex>,
    remaining: usize,
}

impl<'a> Iterator for Uses<'a> {
    type Item = &'a Use;

    fn next(&mut self) -> Option<Self::Item> {
        let index = self.next?;
        let edge = self.owner.edges[index.index()]
            .as_ref()
            .expect("live use edge");
        self.next = edge.next;
        self.remaining -= 1;
        Some(&edge.data)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for Uses<'_> {}
impl std::iter::FusedIterator for Uses<'_> {}

impl UseLists {
    pub fn new() -> Self {
        Self::default()
    }

    fn append_value(&mut self, index: EdgeIndex, value: Value) {
        let chain = self.values.get_mut_or_default(value);
        let previous = chain.last;
        if let Some(last) = previous {
            self.edges[last.index()].as_mut().expect("value tail").next = Some(index);
        } else {
            chain.first = Some(index);
        }
        chain.last = Some(index);
        chain.count += 1;
        let edge = self.edges[index.index()].as_mut().expect("new use edge");
        edge.previous = previous;
        edge.next = None;
    }

    fn unlink_value(&mut self, index: EdgeIndex) {
        let edge = self.edges[index.index()].as_ref().expect("live use edge");
        let (value, previous, next) = (edge.data.value, edge.previous, edge.next);
        if let Some(previous) = previous {
            self.edges[previous.index()]
                .as_mut()
                .expect("previous use edge")
                .next = next;
        }
        if let Some(next) = next {
            self.edges[next.index()]
                .as_mut()
                .expect("next use edge")
                .previous = previous;
        }
        let chain = self.values.get_mut(value).expect("value use chain");
        if previous.is_none() {
            chain.first = next;
        }
        if next.is_none() {
            chain.last = previous;
        }
        chain.count -= 1;
    }

    fn record_use(&mut self, data: Use) {
        let index = self.free.pop().unwrap_or_else(|| {
            self.edges.push(None);
            EdgeIndex::new(self.edges.len() - 1)
        });
        let user_next = self.users.insert(data.user, index);
        if let Some(next) = user_next {
            self.edges[next.index()]
                .as_mut()
                .expect("user head")
                .user_previous = Some(index);
        }
        self.edges[index.index()] = Some(UseEdge {
            data,
            previous: None,
            next: None,
            user_previous: None,
            user_next,
        });
        self.append_value(index, data.value);
    }

    fn remove_edge(&mut self, index: EdgeIndex) {
        self.unlink_value(index);
        let edge = self.edges[index.index()].take().expect("removed use edge");
        if let Some(previous) = edge.user_previous {
            self.edges[previous.index()]
                .as_mut()
                .expect("previous user edge")
                .user_next = edge.user_next;
        } else if let Some(next) = edge.user_next {
            self.users.insert(edge.data.user, next);
        } else {
            self.users.remove(&edge.data.user);
        }
        if let Some(next) = edge.user_next {
            self.edges[next.index()]
                .as_mut()
                .expect("next user edge")
                .user_previous = edge.user_previous;
        }
        self.free.push(index);
    }

    // ============================================================
    // 记录 / 移除
    // ============================================================

    /// 记录一条新指令的所有操作数使用（终结符指令同样走这里）。
    /// 在 `DFG::make_inst` / 终结符发射后调用。
    pub fn record_inst(&mut self, inst: Inst, operands: &[Value]) {
        for (idx, &operand) in operands.iter().enumerate() {
            self.record_use(Use {
                value: operand,
                user: inst,
                operand_idx: idx as u32,
            });
        }
    }

    /// 移除一条指令的所有使用记录。
    /// 只消费已登记的边，不依赖 DFG 当前操作数，改写前后调用均有效。
    /// 代价为O(本条指令的操作数数)，边槽立即回收，后续登记可复用。
    pub fn remove_inst(&mut self, inst: Inst) -> usize {
        let mut count = 0;
        while let Some(&index) = self.users.get(&inst) {
            self.remove_edge(index);
            count += 1;
        }
        count
    }

    // ============================================================
    // 查询
    // ============================================================

    /// 获取某个值的所有使用点。
    pub fn uses(&self, value: Value) -> Uses<'_> {
        let chain = self.values.get(value);
        Uses {
            owner: self,
            next: chain.and_then(|chain| chain.first),
            remaining: chain.map_or(0, |chain| chain.count as usize),
        }
    }

    /// 获取某个值的使用计数。
    pub fn use_count(&self, value: Value) -> usize {
        self.uses(value).len()
    }

    /// 检查值是否有任何使用者。
    pub fn has_uses(&self, value: Value) -> bool {
        self.use_count(value) > 0
    }

    /// 该值的使用指令（去重、保序）。终结符也是指令，因此这里包含
    /// 「用该值作分支条件/跳转实参/返回值」的那条终结符指令。
    pub fn user_insts(&self, value: Value) -> Vec<Inst> {
        let mut out: Vec<Inst> = Vec::new();
        let mut seen = AHashSet::new();
        for u in self.uses(value) {
            if seen.insert(u.user) {
                out.push(u.user);
            }
        }
        out
    }

    /// 该值的使用者**所在块**（去重、保序）。
    pub fn user_blocks(&self, dfg: &DataFlowGraph, value: Value) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::new();
        let mut seen = AHashSet::new();
        for inst in self.user_insts(value) {
            let block = dfg
                .inst_data_opt(inst)
                .map(|i| i.block)
                .unwrap_or(Block(u32::MAX));
            if block != Block(u32::MAX) && seen.insert(block) {
                out.push(block);
            }
        }
        out
    }

    /// 值 `value` 是否被指令 `user` 的第 `idx` 个操作数使用。
    pub fn has_use_at(&self, value: Value, user: Inst, idx: u32) -> bool {
        let mut next = self.users.get(&user).copied();
        while let Some(index) = next {
            let edge = self.edges[index.index()].as_ref().expect("user edge");
            if edge.data.value == value && edge.data.operand_idx == idx {
                return true;
            }
            next = edge.user_next;
        }
        false
    }

    // ============================================================
    // 替换
    // ============================================================

    /// 替换特定指令中的一个槽位。
    pub fn replace_operand(&mut self, old: Value, new: Value, user: Inst, operand_idx: u32) {
        // 在指令自己的边索引中找槽；即使old有大量其他使用者，也不扫描值侧扇出。
        let mut next = self.users.get(&user).copied();
        while let Some(index) = next {
            let edge = self.edges[index.index()].as_ref().expect("user edge");
            next = edge.user_next;
            if edge.data.value == old && edge.data.operand_idx == operand_idx {
                self.remove_edge(index);
            }
        }
        self.record_use(Use {
            value: new,
            user,
            operand_idx,
        });
    }

    /// 替换某个值的所有使用 (RAUW: Replace All Uses With)。
    /// 返回被替换的使用数量。
    ///
    /// 注意：只维护 use-list 侧；DFG 指令操作数由调用方
    /// （`Function::replace_all_uses`）同步更新。
    pub fn replace_all_uses(&mut self, old: Value, new: Value) -> usize {
        if old == new {
            return 0;
        }
        let count = self.use_count(old);
        // 整条值链迁移，指令侧索引仍引用原边；无需逐使用者重建或分配新边。
        while let Some(index) = self.values.get(old).and_then(|chain| chain.first) {
            self.unlink_value(index);
            self.edges[index.index()]
                .as_mut()
                .expect("moved use")
                .data
                .value = new;
            self.append_value(index, new);
        }
        count
    }

    /// 移除某个值的所有使用记录（值死亡时清理 use-list 条目）。
    /// 返回被移除的数量。
    pub fn remove_value(&mut self, value: Value) -> usize {
        let count = self.use_count(value);
        while let Some(index) = self.values.get(value).and_then(|chain| chain.first) {
            self.remove_edge(index);
        }
        count
    }

    /// 清空所有使用信息。
    pub fn clear(&mut self) {
        self.values.clear();
        self.users.clear();
        self.edges.clear();
        self.free.clear();
    }

    // ============================================================
    // 验证 (debug)
    // ============================================================

    /// 验证每个活指令操作数恰有一条值一致的使用记录，包含终结符。
    ///
    /// 按指令句柄和操作数下标建立一次密集索引，双向核对的代价为
    /// O(指令槽位数 + 值槽位数 + 操作数数 + 使用记录数)，不受同值扇出的平方影响。
    pub fn verify(&self, dfg: &DataFlowGraph) -> Result<(), Vec<IrError>> {
        let mut errors = Vec::new();
        let mut offsets = vec![0; dfg.inst_count()];
        let mut operand_count = 0;
        for (inst, instruction) in dfg.insts() {
            offsets[inst.0 as usize] = operand_count;
            operand_count += instruction.operands.len();
        }
        let mut seen = vec![false; operand_count];

        // 使用表键、记录中的值与真实操作数必须一致；坏句柄只报告错误。
        for (value, _) in self.values.iter() {
            for u in self.uses(value) {
                let Some(instruction) = dfg.inst_data_opt(u.user) else {
                    errors.push(IrError::Internal(format!(
                        "use-list for {} references non-existent inst {}",
                        value, u.user
                    )));
                    continue;
                };
                let idx = u.operand_idx as usize;
                if instruction.is_tombstone()
                    || u.value != value
                    || instruction.operands.get(idx) != Some(&value)
                {
                    errors.push(IrError::Internal(format!(
                        "use-list for {}: inst {} operand {} mismatch",
                        value, u.user, u.operand_idx
                    )));
                    continue;
                }
                let slot = offsets[u.user.0 as usize] + idx;
                if std::mem::replace(&mut seen[slot], true) {
                    errors.push(IrError::Internal(format!(
                        "use-list for {}: inst {} operand {} duplicated",
                        value, u.user, u.operand_idx
                    )));
                }
            }
        }

        // 重复操作数拥有不同槽位；缺失记录不会被同值的其它使用掩盖。
        for (inst, instruction) in dfg.insts() {
            let offset = offsets[inst.0 as usize];
            for (idx, &operand) in instruction.operands.iter().enumerate() {
                if !seen[offset + idx] {
                    errors.push(IrError::Internal(format!(
                        "inst {} operand {} (value {}) not found in use-lists for {}",
                        inst, idx, operand, operand
                    )));
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Block;
    use crate::entity::{Inst, TypeId};
    use crate::ir::dfg::DataFlowGraph;
    use crate::ir::inst_flags::InstFlags;
    use crate::ir::opcode::Opcode;
    use smallvec::SmallVec;

    fn make_test_dfg() -> (DataFlowGraph, Block, Value, Value, Value) {
        let mut dfg = DataFlowGraph::new();
        let i32_ty = TypeId(2);

        let (block, params) = dfg.make_block_with_params(&[i32_ty, i32_ty]);
        let inst = dfg.make_inst(
            Opcode::Iadd,
            block,
            smallvec::smallvec![params[0], params[1]],
            SmallVec::new(),
            &[i32_ty],
            InstFlags::NONE,
        );
        let result = dfg.inst_results(inst)[0];
        (dfg, block, params[0], params[1], result)
    }

    #[test]
    fn test_record_and_query() {
        let (dfg, _block, a, b, result) = make_test_dfg();
        let mut use_lists = UseLists::new();

        for (inst, instruction) in dfg.insts() {
            use_lists.record_inst(inst, &instruction.operands);
        }

        assert!(use_lists.has_uses(a));
        assert!(use_lists.has_uses(b));
        assert_eq!(use_lists.use_count(a), 1);
        assert!(!use_lists.has_uses(result));
    }

    #[test]
    fn test_replace_operand() {
        let (dfg, _block, a, _b, result) = make_test_dfg();
        let mut use_lists = UseLists::new();
        let mut iadd_inst = Inst(0);
        for (inst, instruction) in dfg.insts() {
            use_lists.record_inst(inst, &instruction.operands);
            iadd_inst = inst;
        }

        use_lists.replace_operand(a, result, iadd_inst, 0);

        assert!(!use_lists.has_uses(a));
        assert!(use_lists.has_uses(result));
    }

    #[test]
    fn test_replace_all_uses() {
        let (dfg, _block, a, _b, result) = make_test_dfg();
        let mut use_lists = UseLists::new();
        for (inst, instruction) in dfg.insts() {
            use_lists.record_inst(inst, &instruction.operands);
        }

        let count = use_lists.replace_all_uses(a, result);
        assert_eq!(count, 1);
        assert!(!use_lists.has_uses(a));
        assert!(use_lists.has_uses(result));
    }

    /// 终结符就是指令：它的用值按普通 `record_inst` 登记，`user` 即终结符指令。
    #[test]
    fn test_terminator_values_are_plain_inst_uses() {
        let mut dfg = DataFlowGraph::new();
        let b0 = dfg.make_block();
        let mut use_lists = UseLists::new();
        let cond = Value(1);
        let arg = Value(2);
        dfg.set_terminator(
            b0,
            Opcode::Br,
            smallvec::smallvec![cond, arg],
            smallvec::smallvec![
                crate::Immediate::Block(Block(1)),
                crate::Immediate::Block(Block(2)),
                crate::Immediate::Uint(1),
                crate::Immediate::Uint(0),
            ],
        );
        let term_inst = dfg.block_terminator(b0).expect("终结符指令");
        use_lists.record_inst(term_inst, &[cond, arg]);

        assert_eq!(use_lists.use_count(cond), 1);
        assert_eq!(use_lists.use_count(arg), 1);
        assert!(use_lists.has_use_at(cond, term_inst, 0));
        assert!(use_lists.has_use_at(arg, term_inst, 1));
        assert_eq!(use_lists.user_blocks(&dfg, cond), vec![b0]);
        assert_eq!(use_lists.user_insts(cond), vec![term_inst]);
        assert!(
            use_lists.verify(&dfg).is_ok(),
            "{:?}",
            use_lists.verify(&dfg)
        );

        use_lists.remove_inst(term_inst);
        assert!(!use_lists.has_uses(cond));
        assert!(!use_lists.has_uses(arg));
    }

    /// 删除只读取已登记的边，就地改写之后仍能摘除终结符的旧值。
    #[test]
    fn test_remove_inst_after_terminator_rewrite() {
        let mut dfg = DataFlowGraph::new();
        let b0 = dfg.make_block();
        let mut use_lists = UseLists::new();
        dfg.set_terminator(
            b0,
            Opcode::Jmp,
            smallvec::smallvec![Value(1), Value(2)],
            smallvec::smallvec![crate::Immediate::Block(Block(1))],
        );
        let term_inst = dfg.block_terminator(b0).expect("终结符指令");
        use_lists.record_inst(term_inst, &[Value(1), Value(2)]);
        // 就地改写：先把旧值换掉（此时按旧操作数摘除已找不到），再刷新
        dfg.inst_mut(term_inst).operands = smallvec::smallvec![Value(9), Value(9)];
        assert_eq!(use_lists.use_count(Value(9)), 0);
        assert_eq!(use_lists.remove_inst(term_inst), 2);
        use_lists.record_inst(term_inst, &[Value(9), Value(9)]);
        assert_eq!(use_lists.use_count(Value(9)), 2);
        assert!(!use_lists.has_uses(Value(1)));
    }

    fn recorded(dfg: &DataFlowGraph) -> UseLists {
        let mut lists = UseLists::new();
        for (inst, data) in dfg.insts() {
            lists.record_inst(inst, &data.operands);
        }
        lists
    }

    /// 大量指令、重复操作数和终结符共享同一值，仍须逐槽核对。
    #[test]
    fn verify_shared_value_fanout_and_repeated_operands() {
        let (mut dfg, block, a, _, _) = make_test_dfg();
        for _ in 0..8192 {
            dfg.make_inst(
                Opcode::Iadd,
                block,
                smallvec::smallvec![a, a],
                SmallVec::new(),
                &[TypeId(2)],
                InstFlags::NONE,
            );
        }
        dfg.set_terminator(
            block,
            Opcode::Ret,
            smallvec::smallvec![a, a],
            SmallVec::new(),
        );
        let lists = recorded(&dfg);
        assert!(lists.verify(&dfg).is_ok());
        assert_eq!(lists.use_count(a), 8192 * 2 + 3);
    }

    #[test]
    fn verify_rejects_missing_slot_even_when_value_has_other_uses() {
        let (mut dfg, _, a, _, _) = make_test_dfg();
        dfg.inst_mut(Inst(0)).operands = smallvec::smallvec![a, a];
        let mut lists = recorded(&dfg);
        let missing = lists.users[&Inst(0)];
        lists.remove_edge(missing);
        let errors = lists.verify(&dfg).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].to_string().contains("operand 1"));
    }

    #[test]
    fn verify_rejects_duplicate_record_for_one_slot() {
        let (dfg, _, a, _, _) = make_test_dfg();
        let mut lists = recorded(&dfg);
        lists.record_inst(Inst(0), &[a]);
        let errors = lists.verify(&dfg).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].to_string().contains("duplicated"));
    }

    #[test]
    fn verify_rejects_record_value_that_differs_from_its_list_key() {
        let (dfg, _, a, b, _) = make_test_dfg();
        let mut lists = recorded(&dfg);
        let first = lists.values.get(a).unwrap().first.unwrap();
        lists.edges[first.index()].as_mut().unwrap().data.value = b;
        let errors = lists.verify(&dfg).unwrap_err();
        assert!(errors.iter().any(|e| e.to_string().contains("mismatch")));
        assert!(errors.iter().any(|e| e.to_string().contains("not found")));
    }

    /// 陈旧值、越界操作数及越界指令都应诊断，不能索引越界或静默接受。
    #[test]
    fn verify_rejects_stale_and_out_of_range_records() {
        let (mut dfg, _, a, b, _) = make_test_dfg();
        let mut lists = recorded(&dfg);
        dfg.inst_mut(Inst(0)).operands[0] = b;
        lists.record_use(Use {
            value: a,
            user: Inst(0),
            operand_idx: u32::MAX,
        });
        lists.record_inst(Inst(u32::MAX), &[a]);
        let errors = lists.verify(&dfg).unwrap_err();
        assert_eq!(errors.len(), 4);
        assert!(
            errors
                .iter()
                .any(|e| e.to_string().contains("non-existent"))
        );
        assert!(errors.iter().any(|e| e.to_string().contains("not found")));
    }

    #[test]
    fn verify_rejects_uses_of_tombstoned_instruction() {
        let (mut dfg, _, _, _, _) = make_test_dfg();
        let mut lists = recorded(&dfg);
        dfg.tombstone_inst_low(Inst(0));
        assert_eq!(lists.verify(&dfg).unwrap_err().len(), 2);
        lists.remove_inst(Inst(0));
        assert!(lists.verify(&dfg).is_ok());
    }

    /// 刷新共享值的指令不能让边池随改写次数增长；每轮由真实操作数独立核对。
    #[test]
    fn refreshed_edges_reuse_storage_across_shared_values() {
        let (mut dfg, block, a, b, _) = make_test_dfg();
        let mut instructions = Vec::new();
        for _ in 0..257 {
            instructions.push(dfg.make_inst(
                Opcode::Iadd,
                block,
                smallvec::smallvec![a, a],
                SmallVec::new(),
                &[TypeId(2)],
                InstFlags::NONE,
            ));
        }
        let mut lists = recorded(&dfg);
        let edge_count = lists.edges.len();
        for round in 0..8 {
            for &inst in &instructions {
                // 交替改变两个槽位，旧边的值链与摘除后的指令链都须正确。
                let operands = if round % 2 == 0 { [b, a] } else { [a, b] };
                dfg.inst_mut(inst).operands = SmallVec::from_slice(&operands);
                assert_eq!(lists.remove_inst(inst), 2);
                lists.record_inst(inst, &operands);
            }
            assert!(lists.verify(&dfg).is_ok());
            assert_eq!(lists.edges.len(), edge_count, "已释放边槽必须复用");
            assert!(lists.free.is_empty());
        }
        lists.clear();
        assert!(lists.edges.is_empty() && lists.users.is_empty() && lists.free.is_empty());
        for (inst, data) in dfg.insts() {
            lists.record_inst(inst, &data.operands);
        }
        assert!(lists.verify(&dfg).is_ok());
        assert_eq!(lists.edges.len(), edge_count);
    }
}
