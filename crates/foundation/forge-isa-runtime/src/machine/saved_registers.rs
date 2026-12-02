//! 被调方保存区的唯一槽布局；不从指针宽度或主寄存器类别猜测保存大小。
use super::stack::StackBase;
use forge_ir::{IrError, PReg};

/// 槽的最低地址为布局基址 - depth，保存宽度由 reg.class 精确声明。
/// 固定槽以入口 SP 为基，ABI 槽以建立后的 FP 为基。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedRegisterSlot {
    pub reg: PReg,
    pub depth: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedRegisters {
    slots: Vec<SavedRegisterSlot>,
    bytes: u32,
    prefix: u32,
}

impl SavedRegisters {
    /// prefix 是保存区上方已有区域。base 是入口 SP 或 FP 的实际同余类，
    /// 向低地址分配时对齐 base-depth；不能假定 FP 自身余数为零。
    pub fn layout(
        regs: impl IntoIterator<Item = PReg>,
        topology: &forge_ir::RegTopology,
        prefix: u32,
        base: StackBase,
        mut align: impl FnMut(PReg) -> Result<u32, IrError>,
    ) -> Result<Self, IrError> {
        if prefix > i32::MAX as u32 {
            return Err(IrError::Semantic(
                "invalid saved register frame base".into(),
            ));
        }
        let mut slots = Vec::new();
        let mut depth = u64::from(prefix);
        for reg in regs {
            let alignment = align(reg)?;
            if reg.class.bytes() == 0 || alignment == 0 {
                return Err(IrError::Semantic(
                    "saved register width/alignment is incompatible with the frame base".into(),
                ));
            }
            topology
                .get(reg)
                .ok_or_else(|| IrError::Semantic(format!("undeclared saved view {reg:?}")))?;
            // 恢复动作也会写寄存器；不能接受恢复一个槽会破坏另一个保存值的组合。
            if slots
                .iter()
                .any(|s: &SavedRegisterSlot| topology.conflicts(s.reg, reg))
            {
                return Err(IrError::Semantic(
                    "duplicate saved physical register".into(),
                ));
            }
            depth = u64::from(base.aligned_depth(depth + u64::from(reg.class.bytes()), alignment)?);
            slots.push(SavedRegisterSlot {
                reg,
                depth: depth as u32,
            });
        }
        Ok(Self {
            bytes: (depth - u64::from(prefix)) as u32,
            slots,
            prefix,
        })
    }

    pub fn slots(&self) -> &[SavedRegisterSlot] {
        &self.slots
    }

    /// 不含 prefix，包含槽间对齐填充。
    pub fn bytes(&self) -> u32 {
        self.bytes
    }

    /// 保存槽上方的独立区域；空保存集也要保留此前缀，外置序言须实际预留它。
    pub fn prefix(&self) -> u32 {
        self.prefix
    }

    pub fn depth(&self) -> u32 {
        self.prefix + self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::RegClass;

    #[test]
    fn mixed_files_and_widths_share_one_non_overlapping_layout() {
        for word in [8, 16, 32, 64] {
            for prefix in [0, 3, 16, 35] {
                let regs = [
                    PReg::new(2, RegClass::GPR(word)),
                    PReg::new(2, RegClass::FPR(128)),
                    PReg::new(5, RegClass::KReg(16)),
                ];
                let topology =
                    forge_ir::RegTopology::new(regs.into_iter().enumerate().map(|(i, p)| {
                        let region =
                            forge_ir::RegRegion::new(i as u32, 0, u32::from(p.class.bits()));
                        (p, forge_ir::RegStorage::new(region, region))
                    }))
                    .unwrap();
                let saved = SavedRegisters::layout(
                    regs,
                    &topology,
                    prefix,
                    StackBase::aligned(16).unwrap(),
                    |r| Ok(if r.class.is_fp() { 16 } else { 1 }),
                )
                .unwrap();
                let mut previous = prefix;
                for slot in saved.slots() {
                    assert!(slot.depth - u32::from(slot.reg.class.bytes()) >= previous);
                    if slot.reg.class.is_fp() {
                        assert_eq!(slot.depth % 16, 0);
                    }
                    previous = slot.depth;
                }
                assert_eq!(saved.bytes(), previous - prefix);
                assert_eq!(
                    saved
                        .slots()
                        .iter()
                        .rev()
                        .map(|s| s.reg)
                        .collect::<Vec<_>>(),
                    regs.into_iter().rev().collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn rejects_aliases_bad_alignment_and_unrepresentable_depth() {
        let reg = PReg::new(1, RegClass::GPR(32));
        let alias = PReg::new(1, RegClass::GPR(16));
        let topology = forge_ir::RegTopology::new([reg, alias].map(|p| {
            let region = forge_ir::RegRegion::new(0, 0, u32::from(p.class.bits()));
            (p, forge_ir::RegStorage::new(region, region))
        }))
        .unwrap();
        let base = StackBase::aligned(8).unwrap();
        assert!(SavedRegisters::layout([reg, alias], &topology, 0, base, |_| Ok(1)).is_err());
        for align in [0, 3, 16] {
            assert!(SavedRegisters::layout([reg], &topology, 0, base, |_| Ok(align)).is_err());
        }
        assert!(
            SavedRegisters::layout([reg], &topology, i32::MAX as u32, base, |_| Ok(1)).is_err()
        );
        // 空保存集也不能绕过帧坐标与基址契约；回调未被调用不代表输入有效。
        assert!(StackBase::aligned(0).is_err());
        assert!(SavedRegisters::layout([], &topology, u32::MAX, base, |_| Ok(1)).is_err());
    }

    #[test]
    fn saved_slots_align_actual_addresses_when_fp_has_a_nonzero_residue() {
        let reg = PReg::new(1, RegClass::GPR(32));
        let region = forge_ir::RegRegion::new(0, 0, 32);
        let topology =
            forge_ir::RegTopology::new([(reg, forge_ir::RegStorage::new(region, region))]).unwrap();
        let base = StackBase::aligned(16).unwrap().subtract(5);
        let saved = SavedRegisters::layout([reg], &topology, 3, base, |_| Ok(8)).unwrap();
        let depth = saved.slots()[0].depth;
        assert!(depth >= 7);
        assert_eq!((256 - 5 - depth) % 8, 0);
        assert_ne!(depth % 8, 0, "不能只对齐深度，忽略 FP 本身的余数");
    }

    #[test]
    fn an_empty_save_set_preserves_the_reserved_prefix() {
        for prefix in [0, 3, 19, i32::MAX as u32] {
            let saved = SavedRegisters::layout(
                [],
                &forge_ir::RegTopology::default(),
                prefix,
                StackBase::aligned(16).unwrap().subtract(5),
                |_| panic!("empty save set has no transfer alignment"),
            )
            .unwrap();
            assert!(saved.slots().is_empty());
            assert_eq!(saved.bytes(), 0);
            assert_eq!(saved.prefix(), prefix);
            assert_eq!(saved.depth(), prefix);
        }
    }
}
