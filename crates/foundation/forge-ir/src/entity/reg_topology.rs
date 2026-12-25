//! 寄存器的编码身份与物理存储分离。资源编号由后端在机器实例内定义，
//! 核心不解释文件名称，也不认为某两个值类别天然共享存储。
use super::{PReg, RegClass, RegClobber};
use std::collections::HashMap;

/// 一个物理资源内的半开位区间。位 0 为最低有效位，与目标字节序无关。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegRegion {
    pub resource: u32,
    pub start: u32,
    pub end: u32,
}

impl RegRegion {
    pub const fn new(resource: u32, start: u32, end: u32) -> Self {
        Self {
            resource,
            start,
            end,
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        self.resource == other.resource && self.start < other.end && other.start < self.end
    }

    pub fn contains(self, other: Self) -> bool {
        self.resource == other.resource && self.start <= other.start && other.end <= self.end
    }
}

/// value 是值实际占据的位，write 是向该视图写入时可能改动的位。
/// 例如清零扩展写入必须覆盖高位；不能仅按窄操作数宽度推断写入范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegStorage {
    pub value: RegRegion,
    pub write: RegRegion,
}

impl RegStorage {
    pub const fn new(value: RegRegion, write: RegRegion) -> Self {
        Self { value, write }
    }
}

/// 后端提供的完整视图拓扑。未声明视图是错误，不采用按类别推断别名的回退。
#[derive(Clone, Debug, Default)]
pub struct RegTopology {
    views: HashMap<PReg, RegStorage>,
    /// 声明式寄存器对（`pair_of`）引入的双向物理冲突边（配对寄存器 ↔ 两个成员子寄存器）。
    pair_conflicts: HashMap<PReg, Vec<PReg>>,
}

impl RegTopology {
    pub fn new(views: impl IntoIterator<Item = (PReg, RegStorage)>) -> Result<Self, String> {
        let mut result = Self::default();
        for (reg, storage) in views {
            if storage.value.start >= storage.value.end
                || storage.value.end - storage.value.start != u32::from(reg.class.bits())
                || !storage.write.contains(storage.value)
            {
                return Err(format!("invalid physical storage for {reg:?}: {storage:?}"));
            }
            if result.views.insert(reg, storage).is_some() {
                return Err(format!("duplicate physical view {reg:?}"));
            }
        }
        Ok(result)
    }

    pub fn get(&self, reg: PReg) -> Option<RegStorage> {
        self.views.get(&reg).copied()
    }

    /// 为配对寄存器 `pair` 与其两个成员子寄存器 `lo`/`hi` 登记双向物理冲突，
    /// 使分配器与重叠校验原生禁止同时占用配对寄存器及其成员。
    pub fn add_pair_conflict(&mut self, pair: PReg, lo: PReg, hi: PReg) {
        let mut link = |a: PReg, b: PReg| {
            let list = self.pair_conflicts.entry(a).or_default();
            if !list.contains(&b) {
                list.push(b);
            }
        };
        link(pair, lo);
        link(lo, pair);
        link(pair, hi);
        link(hi, pair);
    }

    /// 按编码身份排序，保证调用破坏集等对外产物不依赖 HashMap 遍历顺序。
    pub fn views(&self) -> Vec<(PReg, RegStorage)> {
        let mut views: Vec<_> = self.views.iter().map(|(p, s)| (*p, *s)).collect();
        views.sort_by_key(|(p, _)| (p.class, p.num));
        views
    }

    pub fn require(&self, reg: PReg) -> RegStorage {
        self.get(reg)
            .unwrap_or_else(|| panic!("undeclared physical view {reg:?}"))
    }

    /// 两个长期分配是否能共存：任一方的写入都不能破坏另一方的值。
    pub fn conflicts(&self, a: PReg, b: PReg) -> bool {
        if self
            .pair_conflicts
            .get(&a)
            .is_some_and(|peers| peers.contains(&b))
        {
            return true;
        }
        let a = self.require(a);
        let b = self.require(b);
        a.write.intersects(b.value) || b.write.intersects(a.value)
    }

    pub fn preserves(&self, saved: PReg, value: PReg) -> bool {
        self.require(saved)
            .value
            .contains(self.require(value).value)
    }

    pub fn affects(&self, clobber: RegClobber, value: PReg) -> bool {
        if self
            .pair_conflicts
            .get(&clobber.reg())
            .is_some_and(|peers| peers.contains(&value))
        {
            return true;
        }
        let source = self.require(clobber.reg());
        let region = match clobber {
            RegClobber::All(_) => source.write,
            RegClobber::Bits { start, end, .. } => {
                assert!(
                    start < end && u32::from(end) <= source.value.end - source.value.start,
                    "clobber range exceeds physical view"
                );
                RegRegion::new(
                    source.value.resource,
                    source.value.start + u32::from(start),
                    source.value.start + u32::from(end),
                )
            }
        };
        region.intersects(self.require(value).value)
    }

    /// 按同一值起点选择另一类视图；编码号允许变化，结果顺序固定。
    /// scratch 使用者仍须检查写入范围是否会破坏其它活值。
    pub fn view_as(&self, reg: PReg, class: RegClass) -> Option<PReg> {
        let region = self.require(reg).value;
        self.views
            .iter()
            .filter(|(p, storage)| {
                p.class == class
                    && storage.value.resource == region.resource
                    && storage.value.start == region.start
            })
            .map(|(p, _)| *p)
            .min_by_key(|p| p.num)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole_storage(resource: u32, bits: u32) -> RegStorage {
        let region = RegRegion {
            resource,
            start: 0,
            end: bits,
        };
        RegStorage {
            value: region,
            write: region,
        }
    }

    #[test]
    fn pair_of_conflicts_block_simultaneous_pair_and_member_allocation() {
        let lo = PReg::new(0, RegClass::GPR(8));
        let hi = PReg::new(1, RegClass::GPR(8));
        let pair = PReg::new(0, RegClass::GPR(16));
        let mut topo = RegTopology::new([
            (lo, whole_storage(0, 8)),
            (hi, whole_storage(1, 8)),
            (pair, whole_storage(2, 16)),
        ])
        .unwrap();
        assert!(!topo.conflicts(pair, lo));
        topo.add_pair_conflict(pair, lo, hi);
        assert!(topo.conflicts(pair, lo));
        assert!(topo.conflicts(lo, pair));
        assert!(topo.conflicts(pair, hi));
        assert!(topo.affects(RegClobber::all(pair.num, pair.class), hi));
        assert!(!topo.conflicts(lo, hi));
    }
}
