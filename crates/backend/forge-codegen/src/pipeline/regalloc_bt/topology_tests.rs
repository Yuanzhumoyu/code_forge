//! 使用不连续编码号和偏移子视图，验证分配器实际读取拓扑而非只测试模型查询。
use super::*;
use crate::pipeline::alloc_config::{ClassConfig, SpillLayout};
use forge_ir::*;
use std::collections::HashMap;

#[test]
fn releasing_a_reused_input_does_not_clear_the_new_owner() {
    for bits in [8, 16, 32] {
        let (config, [low, high, _, _]) = config(bits);
        let mut state = BtState::new(&config, HashMap::new());
        let old = XReg::new(0, low.class);
        let new = XReg::new(1, low.class);
        let adjacent = XReg::new(2, high.class);
        state.set_reg_owner(low, old);
        state.set_reg_owner(high, adjacent);
        state.clear_reg_owner(low, old);
        state.set_reg_owner(low, new);
        state.clear_reg_owner(low, old);
        assert_eq!(state.phys_owners(low), vec![new]);
        assert_eq!(state.phys_owners(high), vec![adjacent]);
    }
}

#[test]
fn reserved_aliases_are_excluded_from_free_selection_and_eviction() {
    for bits in [8, 16, 32] {
        for kind in 0..3 {
            let (mut config, [low, high, whole, float]) = config(bits);
            match kind {
                0 => config.sp_reg = Some(whole),
                1 => config.fp_reg = Some(whole),
                _ => config.scratch_regs = std::sync::Arc::new(vec![whole]),
            }
            let mut state = BtState::new(&config, HashMap::new());
            assert!(state.pop_free(low.class).is_none());
            assert_eq!(state.pop_free(float.class), Some(float));
            // 固定操作数可以曾经占用保留资源；驱逐不能借此把它放回普通候选池。
            let owner = XReg::new(0, low.class);
            state.set_reg_owner(low, owner);
            state.assignments.insert(owner, low);
            assert!(
                state
                    .evict_and_assign(XReg::new(1, high.class), high.class, false)
                    .is_err()
            );
            assert!(!state.spill_slots.contains_key(&owner));
        }
    }
}

/// 顺序可缓存，单点状态不能缓存：低编码的保存视图优先，但回避、占用或部分破坏应立即生效。
#[test]
fn ranked_candidates_recheck_dynamic_constraints_and_saved_subviews() {
    for bits in [8, 16, 32] {
        let (mut cfg, [low, high, whole, _]) = config(bits);
        for (saved, first, second) in [(low, low, high), (whole, high, low)] {
            cfg.callee_saved = vec![(saved.class, saved.num)];
            let mut state = BtState::new(&cfg, HashMap::new());
            assert_eq!(state.pop_free(low.class), Some(first));
            assert_eq!(state.pop_free_avoiding(low.class, &[first]), Some(second));
            assert_eq!(state.pop_free_avoiding(low.class, &[whole]), None);
            let owner = XReg::new(1, first.class);
            state.set_reg_owner(first, owner);
            assert_eq!(state.pop_free(low.class), Some(second));
            state.clear_reg_owner(first, owner);
            state.current_clobbers.push(RegClobber::All(first));
            assert_eq!(state.pop_free(low.class), Some(second));
            state.current_clobbers.clear();
            assert_eq!(state.pop_free(low.class), Some(first));
        }
    }
}

/// S2.3：叶子偏好 caller-saved，非叶子保持 callee-saved 优先；缓存键区分两种偏好。
#[test]
fn leaf_functions_prefer_caller_saved_candidates() {
    let (mut leaf, [leaf_low, leaf_high, _, _]) = config(32);
    leaf.callee_saved = vec![(leaf_low.class, leaf_low.num)];
    leaf.is_leaf = true;
    let mut state = BtState::new(&leaf, HashMap::new());
    assert_eq!(
        state.pop_free(leaf_low.class),
        Some(leaf_high),
        "叶子应先用未保存的视图"
    );

    let (mut other, [low, high, _, _]) = config(32);
    other.callee_saved = vec![(low.class, low.num)];
    let mut state = BtState::new(&other, HashMap::new());
    assert_eq!(
        state.pop_free(low.class),
        Some(low),
        "非叶子保持保存视图优先"
    );
    let _ = high;
}

#[test]
fn narrow_write_extension_blocks_a_disjoint_live_value() {
    for bits in [8, 16, 32] {
        let (mut config, [low, high, whole, float]) = config(bits);
        config.topology = std::sync::Arc::new(
            RegTopology::new([low, high, whole, float].map(|reg| {
                let mut storage = config.topology.require(reg);
                if reg == low {
                    storage.write = config.topology.require(whole).value;
                }
                (reg, storage)
            }))
            .unwrap(),
        );
        let mut state = BtState::new(&config, HashMap::new());
        state.set_reg_owner(high, XReg::new(0, high.class));
        assert!(
            state.pop_free(low.class).is_none(),
            "窄值写入会清掉高位活值"
        );
        state.clear_reg_owner(high, XReg::new(0, high.class));
        assert!(state.pop_free(low.class).is_some());
    }
}

#[test]
fn incomplete_backend_topology_is_a_compile_error() {
    let (mut config, [low, _, whole, _]) = config(8);
    let vcode = crate::VCode::<crate::machine::inst::DummyInst>::new();
    let invalid_range = vec![vec![RegClobber::Bits {
        reg: whole,
        start: 0,
        end: 17,
    }]];
    assert!(
        super::contract::validate(&vcode, &config, &invalid_range)
            .unwrap_err()
            .to_string()
            .contains("clobber range")
    );
    config.topology =
        std::sync::Arc::new(RegTopology::new([(low, config.topology.require(low))]).unwrap());
    let error = BacktrackingAllocator::new()
        .allocate(&vcode, &config, &[], &[])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not declare physical storage")
    );
}

fn config(bits: u16) -> (RegAllocConfig, [PReg; 4]) {
    let low = PReg::new(7, RegClass::GPR(bits));
    let high = PReg::new(91, RegClass::GPR(bits));
    let whole = PReg::new(400, RegClass::GPR(bits * 2));
    let float = PReg::new(400, RegClass::FPR(bits * 2));
    let mut config = RegAllocConfig::new(0, 0, 600, None);
    config.sp_reg = None;
    config.classes = std::sync::Arc::new(HashMap::from([
        (
            low.class,
            ClassConfig {
                allocatable: vec![7, 91],
                spill: Some(SpillLayout {
                    size: u32::from(low.class.bytes()),
                    align: 1,
                }),
            },
        ),
        (
            whole.class,
            ClassConfig {
                allocatable: vec![400],
                spill: Some(SpillLayout {
                    size: u32::from(whole.class.bytes()),
                    align: 1,
                }),
            },
        ),
        (
            float.class,
            ClassConfig {
                allocatable: vec![400],
                spill: Some(SpillLayout {
                    size: u32::from(float.class.bytes()),
                    align: 1,
                }),
            },
        ),
    ]));
    config.topology = std::sync::Arc::new(
        RegTopology::new(
            [
                (low, RegRegion::new(80_000, 0, u32::from(bits))),
                (
                    high,
                    RegRegion::new(80_000, u32::from(bits), u32::from(bits) * 2),
                ),
                (whole, RegRegion::new(80_000, 0, u32::from(bits) * 2)),
                (float, RegRegion::new(2, 0, u32::from(bits) * 2)),
            ]
            .map(|(reg, region)| (reg, RegStorage::new(region, region))),
        )
        .unwrap(),
    );
    (config, [low, high, whole, float])
}

#[test]
fn disjoint_subviews_coexist_and_wide_allocation_evicts_every_owner() {
    for bits in [8, 16, 32] {
        let (config, [low, high, whole, float]) = config(bits);
        let mut state = BtState::new(&config, HashMap::new());
        for (id, reg) in [low, high, float].into_iter().enumerate() {
            let value = XReg::new(id as u32, reg.class);
            state.set_reg_owner(reg, value);
            state.assignments.insert(value, reg);
            state.active.insert(value, reg);
        }
        assert_eq!(
            state.phys_owners(whole),
            vec![XReg::new(0, low.class), XReg::new(1, high.class)]
        );
        let result = state
            .evict_and_assign(XReg::new(3, whole.class), whole.class, true)
            .unwrap();
        assert_eq!(result, whole, "必须采用请求类的编码号，不能返回子视图的号");
        assert!(state.spill_slots.contains_key(&XReg::new(0, low.class)));
        assert!(state.spill_slots.contains_key(&XReg::new(1, high.class)));
        assert!(!state.spill_slots.contains_key(&XReg::new(2, float.class)));
        state.clear_reg_owner(whole, XReg::new(3, whole.class));
        assert!(
            state.pop_free(low.class).is_some(),
            "宽视图释放后窄类候选应重新可用"
        );
    }
}

#[test]
fn offset_clobber_only_spills_intersecting_subview() {
    use crate::pipeline::liverange::{LiveInterval, LiveSegment, ProgPoint};
    for bits in [8, 16, 32] {
        let (config, [low, high, whole, _]) = config(bits);
        let mut state = BtState::new(&config, HashMap::new());
        for (id, reg) in [low, high].into_iter().enumerate() {
            let v = XReg::new(id as u32, reg.class);
            let mut iv = LiveInterval::new(v, reg.class);
            iv.segments
                .push(LiveSegment::new(ProgPoint::new(0, 0), ProgPoint::new(0, 8)));
            state.intervals.insert(v, iv);
            state.set_reg_owner(reg, v);
            state.assignments.insert(v, reg);
            state.active.insert(v, reg);
        }
        let mut code = crate::VCode::new();
        let block = code.create_block(Block::new(0));
        code.switch_to_block(block);
        code.push_inst(crate::machine::inst::DummyInst { id: 0 });
        state
            .process_block(
                0,
                code.blocks().next().unwrap(),
                &[],
                &[vec![RegClobber::Bits {
                    reg: whole,
                    start: bits,
                    end: bits * 2,
                }]],
                &mut 0,
            )
            .unwrap();
        assert!(!state.spill_slots.contains_key(&XReg::new(0, low.class)));
        assert!(state.spill_slots.contains_key(&XReg::new(1, high.class)));
    }
}
