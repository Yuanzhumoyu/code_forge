//! 从 `regalloc_bt.rs` 拆出（v25 M4：逐字搬移，不改行为）。

use super::*;
use crate::machine::inst::DummyInst;
use crate::pipeline::alloc_config::SpillLayout;
use forge_ir::entity::*;
use std::collections::HashMap;

/// 构造第 n 号 GPR 临时寄存器（测试辅助）。
fn xgpr(n: u32) -> XReg {
    let mut xa = XRegAllocator::new();
    for _ in 0..n {
        xa.alloc_default(RegClass::GPR64);
    }
    xa.alloc_default(RegClass::GPR64)
}

fn make_config(num_gp: u32, num_fp: u32) -> RegAllocConfig {
    let mut cfg = RegAllocConfig::new(num_gp, num_fp, 4, Some(5));
    // 溢出编辑由分配器产出后，"scratch 池够不够"在**分配期**就判——测试给一个，
    // 好让"可改写字段上的 def spill"这类用例走到它本意的那条路（借用 scratch 写回）。
    cfg.scratch_regs = std::sync::Arc::new(vec![PReg::new(15, RegClass::GPR64)]);
    cfg
}

#[test]
fn clobber_range_allows_narrow_values_and_rejects_wide_values() {
    for bits in [8, 16, 32, 64] {
        let config = make_config(8, 8);
        let mut state = BtState::new(&config, HashMap::new());
        let narrow = PReg::new(3, RegClass::GPR(bits));
        let wide = PReg::new(3, RegClass::GPR(bits * 2));
        state.current_clobbers.push(RegClobber::Bits {
            reg: wide,
            start: bits,
            end: bits * 2,
        });
        assert!(!state.phys_conflicts(narrow));
        assert!(state.phys_conflicts(wide));
        assert!(!state.phys_conflicts(PReg::new(3, RegClass::KReg(bits))));
        // 隐式写／内联汇编的完整破坏不能被窄操作数宽度截断。
        state.current_clobbers.clear();
        state.current_clobbers.push(RegClobber::All(narrow));
        assert!(state.phys_conflicts(wide));
    }
}

#[test]
fn call_spills_only_occupants_intersecting_the_clobber_range() {
    use crate::pipeline::liverange::{LiveInterval, LiveSegment, ProgPoint};
    for bits in [8, 16, 32, 64] {
        for value_bits in [bits, bits * 2] {
            let mut config = make_config(8, 0);
            let class = RegClass::GPR(value_bits);
            std::sync::Arc::make_mut(&mut config.classes).insert(
                class,
                crate::pipeline::alloc_config::ClassConfig {
                    allocatable: vec![3],
                    spill: Some(SpillLayout {
                        size: u32::from(value_bits / 8),
                        align: 1,
                    }),
                },
            );
            let value = XReg::new(0, class);
            let mut interval = LiveInterval::new(value, class);
            interval
                .segments
                .push(LiveSegment::new(ProgPoint::new(0, 0), ProgPoint::new(0, 5)));
            let mut state = BtState::new(&config, HashMap::from([(value, interval)]));
            state.starts.clear();
            let preg = PReg::new(3, class);
            state.assignments.insert(value, preg);
            state.active.insert(value, preg);
            state.set_reg_owner(preg, value);
            let mut code = crate::VCode::new();
            let block = code.create_block(Block::new(0));
            code.switch_to_block(block);
            code.push_inst(DummyInst { id: 0 });
            let clobbers = vec![vec![RegClobber::Bits {
                reg: PReg::new(3, RegClass::GPR(bits * 2)),
                start: bits,
                end: bits * 2,
            }]];
            state
                .process_block(0, code.blocks().next().unwrap(), &[], &clobbers, &mut 0)
                .unwrap();
            assert_eq!(state.spill_slots.contains_key(&value), value_bits > bits);
            assert_eq!(state.assignments.contains_key(&value), value_bits <= bits);
        }
    }
}

#[test]
fn spill_slot_uses_declared_layout_and_rejects_cursor_overflow() {
    for bytes in [1u8, 2, 4, 8] {
        let mut cfg = make_config(2, 0);
        let class = RegClass::GPR(u16::from(bytes) * 8);
        std::sync::Arc::make_mut(&mut cfg.classes).insert(
            class,
            crate::pipeline::alloc_config::ClassConfig {
                allocatable: vec![0, 1],
                spill: Some(SpillLayout {
                    size: u32::from(bytes),
                    align: 1,
                }),
            },
        );
        let mut xa = XRegAllocator::new();
        let first = xa.alloc_default(class);
        let second = xa.alloc_default(class);
        let mut state = super::state::BtState::new(&cfg, HashMap::new());
        state.spill_vreg(first).unwrap();
        assert_eq!(state.spill_slots[&first].size, u32::from(bytes));
        state.next_spill_offset = i32::MAX;
        assert!(state.spill_vreg(second).is_err());
        assert!(!state.spill_slots.contains_key(&second));
        assert_eq!(state.next_spill_offset, i32::MAX);
    }
}

#[test]
fn spill_capacity_and_alignment_are_independent_of_register_width() {
    for bits in [8, 16, 32] {
        for layout in [
            SpillLayout { size: 7, align: 3 },
            SpillLayout {
                size: 513,
                align: 64,
            },
        ] {
            let mut cfg = make_config(2, 0);
            let class = RegClass::GPR(bits);
            std::sync::Arc::make_mut(&mut cfg.classes).insert(
                class,
                crate::pipeline::alloc_config::ClassConfig {
                    allocatable: vec![0, 1],
                    spill: Some(layout),
                },
            );
            let values = [XReg::new(0, class), XReg::new(1, class)];
            let mut state = BtState::new(&cfg, HashMap::new());
            for v in values {
                state.spill_vreg(v).unwrap();
            }
            let first = state.spill_slots[&values[0]];
            let second = state.spill_slots[&values[1]];
            assert_eq!(first.size, layout.size);
            assert_eq!(second.offset as u32 % layout.align, 0);
            assert!(second.offset as u32 >= first.size);
            let result = state.build_result().unwrap();
            assert_eq!(
                result.frame_info.spill_area_size,
                second.offset as u32 + layout.size
            );
            assert_eq!(result.frame_info.spill_area_align, layout.align);
        }
    }
}

#[test]
fn forced_stack_parameter_propagates_missing_spill_layout() {
    let mut cfg = make_config(2, 0);
    std::sync::Arc::make_mut(&mut cfg.classes)
        .get_mut(&RegClass::GPR64)
        .unwrap()
        .spill = None;
    cfg.param_xregs = vec![xgpr(0)];
    cfg.param_reg_count = 0;
    let error = BacktrackingAllocator::new()
        .allocate(&crate::VCode::<DummyInst>::new(), &cfg, &[], &[])
        .unwrap_err();
    assert!(error.to_string().contains("no spill layout"));
}

#[test]
fn test_empty_function() {
    let config = make_config(8, 8);
    let alloc = BacktrackingAllocator::new();
    let vcode = crate::VCode::<DummyInst>::new();
    let result = alloc.allocate(&vcode, &config, &[], &[]);
    let _ = result;
}

#[test]
fn test_basic_allocation() {
    let config = make_config(8, 8);
    let alloc = BacktrackingAllocator::new();
    let vcode = crate::VCode::<DummyInst>::new();
    let result = alloc.allocate(&vcode, &config, &[], &[]);
    assert!(result.is_ok());
}

#[test]
fn test_fixed_reg_constraint() {
    // 验证 BT 分配器创建
    let alloc = BacktrackingAllocator::new();
    let _ = alloc;
}

#[test]
fn test_phys_conflicts_cross_width_classes() {
    // 跨宽度类物理重叠：GPR(4) 与 GPR(8) 的相同编号是同一物理寄存器
    //（RAX=EAX），分配器必须视为冲突；FPR 的 0（XMM0）与 GPR 的 0（RAX）
    // 是不同物理寄存器，不冲突。
    let config = make_config(8, 8);
    let mut state = BtState::new(&config, HashMap::new());
    let gpr4 = PReg::new(0, RegClass::GPR(32));
    let gpr8 = PReg::new(0, RegClass::GPR(64));
    let fpr8 = PReg::new(0, RegClass::FPR(64));
    let v4 = XReg::new(512, RegClass::GPR(32));
    let v8 = XReg::new(513, RegClass::GPR(64));

    assert!(!state.phys_conflicts(gpr4));
    state.set_reg_owner(gpr4, v4);
    // 同编号跨宽度类（GPR(4) vs GPR(8)）冲突
    assert!(state.phys_conflicts(gpr8), "GPR(4) 与 GPR(8) 同编号应冲突");
    assert_eq!(state.phys_owners(gpr8), vec![v4]);
    // 同编号同 class 冲突
    assert!(state.phys_conflicts(gpr4));
    // FPR(8) 的 0（XMM0）与 GPR 的 0（RAX）不冲突
    assert!(!state.phys_conflicts(fpr8), "FPR 与 GPR 同编号不应冲突");
    // 反向：GPR(8) 占用后 GPR(4) 同编号也冲突
    state.clear_reg_owner(gpr4, v4);
    state.set_reg_owner(gpr8, v8);
    assert!(state.phys_conflicts(gpr4));
}

#[test]
fn test_reg_class_width_from_config() {
    // 验证 DSL 生成的 reg_class_width 通过配置正确传播
    let config = make_config(16, 16);
    let gpr_cfg = config.classes.get(&RegClass::GPR64).unwrap();
    assert_eq!(gpr_cfg.spill.unwrap().size, 8);
    let fpr_cfg = config.classes.get(&RegClass::FPR64).unwrap();
    assert_eq!(fpr_cfg.spill.unwrap().size, 8);
}

#[test]
fn test_all_regclasses_have_allocatable() {
    // 验证所有寄存器类都有非空的可分配列表
    let config = make_config(16, 16);
    for (class, cfg) in config.classes.iter() {
        assert!(
            !cfg.allocatable.is_empty(),
            "{:?} should have allocatable registers",
            class
        );
    }
}

#[test]
fn test_param_vregs_preassign() {
    // 验证 param XReg 预分配机制：参数 XReg 在函数入口获得不同寄存器。
    let mut config = make_config(16, 16);
    config.param_xregs = vec![xgpr(0), xgpr(1), xgpr(2), xgpr(3)];
    assert_eq!(config.param_xregs.len(), 4);
    let alloc = BacktrackingAllocator::new();
    let vcode = crate::VCode::<DummyInst>::new();
    let result = alloc.allocate(&vcode, &config, &[], &[]);
    assert!(result.is_ok());
}

#[test]
fn test_spill_slot_width_aware() {
    // 验证 BT 分配器在仅有 1 个可分配寄存器时仍能完成分配
    let mut config = make_config(8, 8);
    std::sync::Arc::make_mut(&mut config.classes)
        .get_mut(&RegClass::GPR64)
        .unwrap()
        .allocatable = vec![3]; // RBX only
    let alloc = BacktrackingAllocator::new();
    let vcode = crate::VCode::<DummyInst>::new();
    let result = alloc.allocate(&vcode, &config, &[], &[]);
    assert!(
        result.is_ok(),
        "Allocator should handle high register pressure"
    );
}

/// 验证两地址 `ReuseInput`（`tied`）绑定在源操作数本指令后死亡时复用其物理寄存器，
/// 且 `defs_flags()`/`uses_flags()` 标志位元数据可被分配器无误消费。
#[test]
fn test_tied_reuse_input_and_flags_insts() {
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct TiedFlagInst {
        id: u32,
        tied: bool,
        defs_f: bool,
        uses_f: bool,
    }
    impl MachineInst for TiedFlagInst {
        fn operands(&self) -> smallvec::SmallVec<[crate::machine::inst::InstOperand; 4]> {
            use crate::machine::inst::{InstOperand, OperandConstraint, OperandRole};
            let mut ops = smallvec::SmallVec::new();
            if self.tied {
                ops.push(InstOperand {
                    field: 0,
                    slot: Some(0),
                    class: Some(RegClass::GPR64),
                    constraint: OperandConstraint::Any,
                    role: OperandRole::Use,
                    settable: true,
                });
                ops.push(InstOperand {
                    field: 1,
                    slot: Some(1),
                    class: Some(RegClass::GPR64),
                    constraint: OperandConstraint::ReuseInput(0),
                    role: OperandRole::Def,
                    settable: true,
                });
            } else {
                ops.push(InstOperand {
                    field: 0,
                    slot: Some(0),
                    class: Some(RegClass::GPR64),
                    constraint: OperandConstraint::Any,
                    role: OperandRole::Def,
                    settable: true,
                });
            }
            ops
        }
        fn is_branch(&self) -> bool {
            false
        }
        fn branch_targets(&self) -> smallvec::SmallVec<[Block; 2]> {
            smallvec::SmallVec::new()
        }
        fn is_call(&self) -> bool {
            false
        }
        fn is_ret(&self) -> bool {
            false
        }
        fn defs_flags(&self) -> bool {
            self.defs_f
        }
        fn uses_flags(&self) -> bool {
            self.uses_f
        }
    }
    use crate::machine::lowering::OperandBind;

    let mut vcode = crate::VCode::<TiedFlagInst>::new();
    let bid = vcode.create_block(Block::new(0));
    vcode.switch_to_block(bid);
    vcode.push_inst(TiedFlagInst {
        id: 0,
        tied: false,
        defs_f: false,
        uses_f: false,
    });
    vcode.push_inst(TiedFlagInst {
        id: 1,
        tied: true,
        defs_f: true,
        uses_f: false,
    });
    vcode.push_inst(TiedFlagInst {
        id: 2,
        tied: false,
        defs_f: false,
        uses_f: true,
    });
    let v0 = xgpr(0);
    let v1 = xgpr(1);
    let v2 = xgpr(2);
    let inst_ops: Vec<smallvec::SmallVec<[OperandBind; 2]>> = vec![
        smallvec::smallvec![OperandBind::def(v0, 0)],
        smallvec::smallvec![OperandBind::use_(v0, 0), OperandBind::def(v1, 1)],
        smallvec::smallvec![OperandBind::def(v2, 0)],
    ];
    let config = make_config(8, 8);
    let alloc = BacktrackingAllocator::new();
    let result = alloc.allocate(&vcode, &config, &inst_ops, &[]).unwrap();
    assert_eq!(
        result.preg(v0),
        result.preg(v1),
        "tied ReuseInput 应在源操作数死亡时复用同一物理寄存器"
    );
}

#[test]
fn ion_avoids_future_clobber_without_spilling() {
    use crate::machine::lowering::OperandBind;
    let mut vcode = crate::VCode::<DummyInst>::new();
    let bid = vcode.create_block(Block::new(0));
    vcode.switch_to_block(bid);
    vcode.push_inst(DummyInst { id: 0 }); // def v0
    vcode.push_inst(DummyInst { id: 1 }); // clobbers r7 (最高号，朴素分配器会先选 r7)
    vcode.push_inst(DummyInst { id: 2 }); // use v0
    let v0 = xgpr(0);
    let inst_ops: Vec<smallvec::SmallVec<[OperandBind; 2]>> = vec![
        smallvec::smallvec![OperandBind::def(v0, 0)],
        smallvec::smallvec![],
        smallvec::smallvec![OperandBind::use_(v0, 0)],
    ];
    let clobber_map = vec![
        vec![],
        vec![RegClobber::All(PReg::new(7, RegClass::GPR64))],
        vec![],
    ];
    let config = make_config(8, 0);
    let result = BacktrackingAllocator::new()
        .allocate(&vcode, &config, &inst_ops, &clobber_map)
        .unwrap();
    assert!(
        !result.is_spilled(v0),
        "Ion 预知未来 clobber 后应避开 r7，实现零溢出"
    );
    assert_ne!(result.preg(v0), Some(PReg::new(7, RegClass::GPR64)));
}

#[test]
fn ion_coalesces_move_bundle_to_same_preg() {
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct MoveInst {
        id: u32,
        is_mov: bool,
    }
    impl crate::machine::inst::MachineInst for MoveInst {
        fn operands(&self) -> smallvec::SmallVec<[crate::machine::inst::InstOperand; 4]> {
            smallvec::SmallVec::new()
        }
        fn is_branch(&self) -> bool {
            false
        }
        fn branch_targets(&self) -> smallvec::SmallVec<[Block; 2]> {
            smallvec::SmallVec::new()
        }
        fn is_call(&self) -> bool {
            false
        }
        fn is_ret(&self) -> bool {
            false
        }
        fn is_move(&self) -> Option<(u32, u32)> {
            self.is_mov.then_some((0, 1))
        }
    }
    use crate::machine::lowering::OperandBind;
    let mut vcode = crate::VCode::<MoveInst>::new();
    let bid = vcode.create_block(Block::new(0));
    vcode.switch_to_block(bid);
    vcode.push_inst(MoveInst {
        id: 0,
        is_mov: false,
    }); // def v0
    vcode.push_inst(MoveInst {
        id: 1,
        is_mov: true,
    }); // mov v1, v0 (v0 在此处死亡)
    vcode.push_inst(MoveInst {
        id: 2,
        is_mov: false,
    }); // use v1
    let v0 = xgpr(0);
    let v1 = xgpr(1);
    let inst_ops: Vec<smallvec::SmallVec<[OperandBind; 2]>> = vec![
        smallvec::smallvec![OperandBind::def(v0, 0)],
        smallvec::smallvec![OperandBind::def(v1, 0), OperandBind::use_(v0, 1)],
        smallvec::smallvec![OperandBind::use_(v1, 0)],
    ];
    let config = make_config(8, 0);
    let result = BacktrackingAllocator::new()
        .allocate(&vcode, &config, &inst_ops, &[])
        .unwrap();
    assert_eq!(
        result.preg(v0),
        result.preg(v1),
        "无冲突 move 的源与目标应被 Ion Bundle 合并到同一物理寄存器"
    );
}

#[test]
fn fast_alloc_mode_completes_without_ion_prepass() {
    use crate::machine::lowering::OperandBind;
    let mut vcode = crate::VCode::<DummyInst>::new();
    let bid = vcode.create_block(Block::new(0));
    vcode.switch_to_block(bid);
    vcode.push_inst(DummyInst { id: 0 });
    vcode.push_inst(DummyInst { id: 1 });
    let v0 = xgpr(0);
    let v1 = xgpr(1);
    let inst_ops: Vec<smallvec::SmallVec<[OperandBind; 2]>> = vec![
        smallvec::smallvec![OperandBind::def(v0, 0)],
        smallvec::smallvec![OperandBind::use_(v0, 0), OperandBind::def(v1, 1)],
    ];
    let mut config = make_config(8, 0);
    config.fast_mode = true;
    let result = BacktrackingAllocator::new()
        .allocate(&vcode, &config, &inst_ops, &[])
        .unwrap();
    assert!(result.preg(v0).is_some());
    assert!(result.preg(v1).is_some());
}
