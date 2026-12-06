//! 纯搬入直接 reload 到固定落点；任意寄存器文件和非同号别名均消费声明拓扑。
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FixedMove {
    class: RegClass,
    extra_use: bool,
}

impl MachineInst for FixedMove {
    fn operands(&self) -> smallvec::SmallVec<[InstOperand; 4]> {
        let operand = |field, number, role| InstOperand {
            field,
            slot: Some(number),
            class: Some(self.class),
            constraint: OperandConstraint::Any,
            role,
            settable: field == 13,
        };
        let mut result = smallvec::smallvec![operand(13, 3, OperandRole::Use)];
        if self.extra_use {
            result.push(operand(17, 21, OperandRole::Use));
        }
        result.push(operand(29, 42, OperandRole::Def));
        result
    }
    fn is_move(&self) -> Option<(u32, u32)> {
        Some((42, 3))
    }
    fn is_branch(&self) -> bool {
        false
    }
    fn is_call(&self) -> bool {
        false
    }
    fn is_ret(&self) -> bool {
        false
    }
    fn branch_targets(&self) -> smallvec::SmallVec<[Block; 2]> {
        smallvec::smallvec![]
    }
    fn is_reg_field_settable(&self, field: usize) -> bool {
        field == 13
    }
}

#[test]
fn fixed_reload_obeys_declared_storage_and_rejects_other_live_sources() {
    for bits in [8, 16, 24, 32, 64, 128, 256] {
        for class in [
            RegClass::GPR(bits),
            RegClass::FPR(bits),
            RegClass::VEC(bits),
            RegClass::KReg(bits),
        ] {
            let vreg = XReg::new(0, class);
            let mut config = cfg(0);
            let fixed = PReg::new(42, class);
            let alias = PReg::new(97, class);
            let storage = forge_ir::RegStorage::new(
                forge_ir::RegRegion::new(731, 0, u32::from(bits)),
                forge_ir::RegRegion::new(731, 0, u32::from(bits)),
            );
            config.topology = std::sync::Arc::new(
                forge_ir::RegTopology::new([(fixed, storage), (alias, storage)]).unwrap(),
            );
            let slots = [Some(SpillSlot {
                offset: 0,
                size: u32::from(bits / 8),
            })];
            let binds = [smallvec::smallvec![OperandBind::use_(vreg, 13)]];
            let mut vcode = crate::VCode::new();
            let block = vcode.create_block(Block::new(0));
            vcode.switch_to_block(block);
            vcode.push_inst(FixedMove {
                class,
                extra_use: false,
            });
            let edits = build_spill_edits(&vcode, &binds, &[], &slots, &config).unwrap();
            assert!(
                matches!(edits[0][0], SpillEdit::Reload { scratch, width, .. }
                if scratch == fixed && width == bits / 8)
            );
            config.protected_regs.insert(0, vec![alias]);
            assert!(build_spill_edits(&vcode, &binds, &[], &slots, &config).is_err());
            config.protected_regs.clear();
            vcode.blocks_mut().next().unwrap().instructions[0].extra_use = true;
            assert!(build_spill_edits(&vcode, &binds, &[], &slots, &config).is_err());
        }
    }
}
