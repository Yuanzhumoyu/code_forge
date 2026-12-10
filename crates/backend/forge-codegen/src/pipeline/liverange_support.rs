//! 稠密活区间分析的支持结构（S2.1）：位集合 + `XReg → 稠密索引`。
//!
//! 旧实现每个块用 `HashSet<XReg>` 存 use/def/live_in/live_out，每轮固定点还要
//! 克隆整个集合。这里换成两件机器友好的东西：
//!
//! - [`BitSet`]：块级 use/def/live_in/live_out 的位集合（每 64 个值一个字）；
//! - [`DenseXRegs`]：把函数里出现的 `XReg` 映射到稠密临时索引，位集合与
//!   `LiveInterval` 数组都以它下标。
//!
//! **`XReg` 编号唯一性**：生产路径上所有 `XReg` 都由 [`forge_ir::XRegAllocator`]
//! 单调分配（全局唯一），因此用 `index()` 做一级查表即可；同号不同类的组合只在
//! 测试手工构造时出现，且从不落在同一个映射里（debug 断言兜住）。

use forge_ir::XReg;

/// 一级查表的空槽标记。
const NONE: u32 = u32::MAX;

/// 定长位集合：按 `u64` 字存储。
#[derive(Clone, PartialEq, Eq, Default)]
pub(super) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    /// 容纳 `bits` 个位（至少一个字，避免空向量上的索引越界语义）。
    pub(super) fn with_bits(bits: usize) -> Self {
        Self {
            words: vec![0; bits.div_ceil(64)],
        }
    }

    pub(super) fn set(&mut self, bit: usize) {
        self.words[bit / 64] |= 1 << (bit % 64);
    }

    pub(super) fn test(&self, bit: usize) -> bool {
        self.words[bit / 64] & (1 << (bit % 64)) != 0
    }

    /// 清零（复用已分配的存储）。
    pub(super) fn reset(&mut self) {
        self.words.iter_mut().for_each(|w| *w = 0);
    }

    /// `self = self ∪ other`；返回是否真的变了。
    pub(super) fn union_with(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            let merged = *a | *b;
            if merged != *a {
                *a = merged;
                changed = true;
            }
        }
        changed
    }

    /// `self = self ∪ other`（忽略返回值的热路径包装）。
    pub(super) fn union(&mut self, other: &Self) {
        let _ = self.union_with(other);
    }

    /// `self = self & !other`。
    pub(super) fn and_not(&mut self, other: &Self) {
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a &= !*b;
        }
    }

    /// 按升序迭代被置位的下标。
    pub(super) fn iter_set(&self) -> impl Iterator<Item = usize> + '_ {
        self.words
            .iter()
            .enumerate()
            .flat_map(|(word_index, &word)| {
                let mut bits = word;
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let offset = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    Some(word_index * 64 + offset)
                })
            })
    }
}

/// `XReg → 稠密索引` 的一级查表。
pub(super) struct DenseXRegs {
    /// `XReg::index()` → 稠密索引（或 [`NONE`]）。
    lookup: Vec<u32>,
    regs: Vec<XReg>,
}

impl DenseXRegs {
    pub(super) fn new() -> Self {
        Self {
            lookup: Vec::new(),
            regs: Vec::new(),
        }
    }

    /// 已登记的稠密索引；未登记返回 `None`。
    pub(super) fn get(&self, xreg: XReg) -> Option<usize> {
        let slot = *self.lookup.get(xreg.index() as usize)?;
        (slot != NONE).then_some(slot as usize)
    }

    /// 登记并返回稠密索引（重复登记返回既有索引）。
    pub(super) fn ensure(&mut self, xreg: XReg) -> usize {
        if let Some(id) = self.get(xreg) {
            debug_assert_eq!(
                self.regs[id], xreg,
                "XReg 编号必须全局唯一（同号不同类不能落在同一映射）"
            );
            return id;
        }
        let id = self.regs.len();
        let index = xreg.index() as usize;
        if self.lookup.len() <= index {
            self.lookup.resize(index + 1, NONE);
        }
        self.lookup[index] = id as u32;
        self.regs.push(xreg);
        id
    }

    pub(super) fn len(&self) -> usize {
        self.regs.len()
    }

    pub(super) fn xreg(&self, dense: usize) -> XReg {
        self.regs[dense]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::RegClass;

    fn xr(index: u32) -> XReg {
        XReg::new(index, RegClass::GPR(64))
    }

    #[test]
    fn bitset_union_and_iteration_are_dense() {
        let mut set = BitSet::with_bits(130);
        set.set(0);
        set.set(64);
        set.set(129);
        assert!(set.test(0) && set.test(64) && set.test(129));
        assert!(!set.test(1));
        assert_eq!(set.iter_set().collect::<Vec<_>>(), vec![0, 64, 129]);

        let mut other = BitSet::with_bits(130);
        other.set(1);
        other.set(64);
        assert!(set.union_with(&other));
        assert_eq!(set.iter_set().collect::<Vec<_>>(), vec![0, 1, 64, 129]);
        assert!(!set.union_with(&other));

        set.and_not(&other);
        assert!(!set.test(1));
        assert!(set.test(0));
    }

    #[test]
    fn dense_registry_round_trips_and_is_idempotent() {
        let mut regs = DenseXRegs::new();
        assert_eq!(regs.ensure(xr(512)), 0);
        assert_eq!(regs.ensure(xr(700)), 1);
        assert_eq!(regs.ensure(xr(512)), 0);
        assert_eq!(regs.len(), 2);
        assert_eq!(regs.xreg(1), xr(700));
        assert_eq!(regs.get(xr(513)), None);
    }
}
