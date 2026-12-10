//! 稠密寄存器映射（S2.1）：按 `XReg` 的稠密临时索引直接下标。
//!
//! 旧实现 `assignments`/`spill_slots`/`active`/`intervals` 都是 `HashMap<XReg, _>`，
//! 分配器热路径上每条指令、每个操作数都要哈希一次。`XReg` 由
//! [`forge_ir::XRegAllocator`] 单调分配、编号全局唯一，因此可以用
//! `XReg::index()` 做一级查表，把值放进 `Vec<Option<V>>`：
//!
//! - `get`/`insert`/`remove`/`contains_key` 都是 O(1) 数组访问；
//! - 迭代按稠密下标升序，天然确定（旧 `HashMap` 的顺序只在显式排序后才被使用）；
//! - 输出边界仍以 `XReg` 身份暴露（`keys`/`iter` 返回 `&XReg`）。
//!
//! **唯一性前提**：同一映射里不会出现同 `index` 不同 `class` 的两个 `XReg`
//! （生产路径由 `XRegAllocator` 保证；debug 断言兜住手工构造的测试）。

use forge_ir::XReg;

/// 一级查表的空槽标记。
const NONE: u32 = u32::MAX;

pub(super) struct DenseMap<V> {
    /// `XReg::index()` → 稠密下标（或 [`NONE`]）。
    lookup: Vec<u32>,
    regs: Vec<XReg>,
    values: Vec<Option<V>>,
    present: usize,
}

impl<V> Default for DenseMap<V> {
    fn default() -> Self {
        Self {
            lookup: Vec::new(),
            regs: Vec::new(),
            values: Vec::new(),
            present: 0,
        }
    }
}

impl<V> DenseMap<V> {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// 从 `(XReg, V)` 序列构造（测试与区间表转接用）。
    #[cfg(test)]
    pub(super) fn from_pairs<I: IntoIterator<Item = (XReg, V)>>(pairs: I) -> Self {
        let mut map = Self::new();
        for (xreg, value) in pairs {
            map.insert(xreg, value);
        }
        map
    }

    fn id_of(&self, xreg: &XReg) -> Option<usize> {
        let slot = *self.lookup.get(xreg.index() as usize)?;
        (slot != NONE).then_some(slot as usize)
    }

    fn ensure_id(&mut self, xreg: XReg) -> usize {
        if let Some(id) = self.id_of(&xreg) {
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
        self.values.push(None);
        id
    }

    pub(super) fn get(&self, xreg: &XReg) -> Option<&V> {
        self.id_of(xreg).and_then(|id| self.values[id].as_ref())
    }

    pub(super) fn contains_key(&self, xreg: &XReg) -> bool {
        self.get(xreg).is_some()
    }

    pub(super) fn insert(&mut self, xreg: XReg, value: V) -> Option<V> {
        let id = self.ensure_id(xreg);
        let previous = self.values[id].replace(value);
        if previous.is_none() {
            self.present += 1;
        }
        previous
    }

    pub(super) fn remove(&mut self, xreg: &XReg) -> Option<V> {
        let id = self.id_of(xreg)?;
        let previous = self.values[id].take();
        if previous.is_some() {
            self.present -= 1;
        }
        previous
    }

    pub(super) fn len(&self) -> usize {
        self.present
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&XReg, &V)> {
        self.values
            .iter()
            .enumerate()
            .filter_map(move |(id, value)| value.as_ref().map(|value| (&self.regs[id], value)))
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &XReg> {
        self.iter().map(|(xreg, _)| xreg)
    }

    /// 保留满足条件的项（`HashMap::retain` 的形状）。
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&XReg, &mut V) -> bool) {
        let Self {
            regs,
            values,
            present,
            ..
        } = self;
        let mut kept = 0usize;
        for id in 0..values.len() {
            let keep_it = match values[id].as_mut() {
                Some(value) => keep(&regs[id], value),
                None => continue,
            };
            if keep_it {
                kept += 1;
            } else {
                values[id] = None;
            }
        }
        *present = kept;
    }
}

impl<V> std::ops::Index<&XReg> for DenseMap<V> {
    type Output = V;

    fn index(&self, xreg: &XReg) -> &Self::Output {
        self.get(xreg)
            .unwrap_or_else(|| panic!("DenseMap: XReg {} 未登记", xreg.index()))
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
    fn dense_map_behaves_like_a_keyed_map() {
        let mut map = DenseMap::new();
        assert_eq!(map.len(), 0);
        assert_eq!(map.insert(xr(512), 7u32), None);
        assert_eq!(map.insert(xr(700), 9), None);
        assert_eq!(map.insert(xr(512), 8), Some(7));
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&xr(512)), Some(&8));
        assert_eq!(map[&xr(700)], 9);
        assert!(map.contains_key(&xr(512)));

        let mut seen: Vec<u32> = map.keys().map(|x| x.index()).collect();
        seen.sort_unstable();
        assert_eq!(seen, vec![512, 700]);

        map.retain(|_, value| *value > 8);
        assert_eq!(map.len(), 1);
        assert!(!map.contains_key(&xr(512)));
        assert_eq!(map.remove(&xr(700)), Some(9));
        assert_eq!(map.len(), 0);
    }
}
