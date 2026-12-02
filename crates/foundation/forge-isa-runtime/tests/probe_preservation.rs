use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};
use forge_isa_runtime::machine::{
    frame::SpillLayout,
    probe::{ProbePreservation, ProbeStack},
    stack::StackBase,
};

fn transfers(topology: &RegTopology) -> Vec<(PReg, SpillLayout)> {
    topology
        .views()
        .into_iter()
        .map(|(r, _)| {
            (
                r,
                SpillLayout {
                    size: u32::from(r.class.bytes()),
                    align: 1,
                },
            )
        })
        .collect()
}

#[test]
fn physical_aliases_select_a_complete_restorable_view_at_any_width() {
    for bits in [8, 16, 32] {
        let low = PReg::new(4, RegClass::GPR(bits));
        let high = PReg::new(77, RegClass::FPR(bits));
        let whole = PReg::new(90, RegClass::VEC(bits * 2));
        let stack = PReg::new(99, RegClass::GPR(bits));
        let full = RegRegion::new(0, 0, u32::from(bits) * 2);
        let sp = RegRegion::new(1, 0, u32::from(bits));
        let topology = RegTopology::new([
            (
                low,
                RegStorage::new(RegRegion::new(0, 0, u32::from(bits)), full),
            ),
            (
                high,
                RegStorage::new(
                    RegRegion::new(0, u32::from(bits), u32::from(bits) * 2),
                    full,
                ),
            ),
            (whole, RegStorage::new(full, full)),
            (stack, RegStorage::new(sp, sp)),
        ])
        .unwrap();
        let plan = ProbePreservation::plan(
            &topology,
            &[low, high],
            &[low],
            ProbeStack {
                reg: stack,
                entry: StackBase::aligned(12).unwrap(),
                call: StackBase::congruent(6, 2).unwrap(),
                budget: 32,
            },
            transfers(&topology),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(plan.saved.slots().len(), 1);
        assert_eq!(plan.saved.slots()[0].reg, whole);
        assert_eq!((120 - plan.depth) % 6, 2);
        assert!(plan.depth >= u32::from(whole.class.bytes()));
        assert!(
            ProbePreservation::plan(
                &topology,
                &[low, high],
                &[low],
                ProbeStack {
                    reg: stack,
                    entry: StackBase::aligned(12).unwrap(),
                    call: StackBase::aligned(1).unwrap(),
                    budget: 0
                },
                transfers(&topology),
                |_| Ok(())
            )
            .is_err()
        );
    }
}

#[test]
fn narrow_transfer_and_its_alignment_are_alternatives_to_a_wide_save() {
    let narrow = PReg::new(7, RegClass::GPR(8));
    let wide = PReg::new(2, RegClass::VEC(128));
    let stack = PReg::new(3, RegClass::GPR(16));
    let topology = RegTopology::new([narrow, wide, stack].map(|r| {
        let value = RegRegion::new(u32::from(r == stack), 0, u32::from(r.class.bits()));
        (r, RegStorage::new(value, value))
    }))
    .unwrap();
    let mut candidates = transfers(&topology);
    candidates.insert(0, (narrow, SpillLayout { size: 1, align: 16 }));
    let plan = ProbePreservation::plan(
        &topology,
        &[narrow],
        &[narrow],
        ProbeStack {
            reg: stack,
            entry: StackBase::aligned(1).unwrap(),
            call: StackBase::aligned(1).unwrap(),
            budget: 1,
        },
        candidates,
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(plan.depth, 1);
    assert_eq!(plan.saved.slots()[0].reg, narrow);
}

#[test]
fn unreachable_slot_order_retries_without_changing_register_names() {
    let regs = [
        PReg::new(1, RegClass::GPR(16)),
        PReg::new(2, RegClass::GPR(16)),
    ];
    let stack = PReg::new(3, RegClass::GPR(16));
    let topology = RegTopology::new(regs.into_iter().chain([stack]).map(|r| {
        let value = RegRegion::new(r.num, 0, 16);
        (r, RegStorage::new(value, value))
    }))
    .unwrap();
    let mut attempts = 0;
    let plan = ProbePreservation::plan(
        &topology,
        &regs,
        &regs,
        ProbeStack {
            reg: stack,
            entry: StackBase::aligned(1).unwrap(),
            call: StackBase::aligned(1).unwrap(),
            budget: 4,
        },
        transfers(&topology),
        |plan| {
            attempts += 1;
            // 第一个值只有零位移访存，初始排列把第二个值放在零位移处。
            if plan.saved.slots().last().unwrap().reg == regs[0] {
                Ok(())
            } else {
                Err(forge_ir::IrError::Emit("unreachable slot".into()))
            }
        },
    )
    .unwrap();
    assert_eq!(attempts, 2);
    assert_eq!(plan.saved.slots().last().unwrap().reg, regs[0]);
}

#[test]
fn incompatible_restore_writes_retry_a_joint_view() {
    let low = PReg::new(1, RegClass::GPR(8));
    let high = PReg::new(2, RegClass::GPR(8));
    let extended_low = PReg::new(3, RegClass::VEC(24));
    let extended_high = PReg::new(4, RegClass::VEC(24));
    let whole = PReg::new(5, RegClass::VEC(32));
    let stack = PReg::new(6, RegClass::GPR(16));
    let topology = RegTopology::new(
        [
            (low, RegRegion::new(0, 0, 8)),
            (high, RegRegion::new(0, 24, 32)),
            (extended_low, RegRegion::new(0, 0, 24)),
            (extended_high, RegRegion::new(0, 8, 32)),
            (whole, RegRegion::new(0, 0, 32)),
            (stack, RegRegion::new(1, 0, 16)),
        ]
        .map(|(reg, region)| (reg, RegStorage::new(region, region))),
    )
    .unwrap();
    // 两个 24 位搬运各自不破坏另一入口值，但保存视图互相冲突，需回溯联合视图。
    let plan = ProbePreservation::plan(
        &topology,
        &[low, high],
        &[whole],
        ProbeStack {
            reg: stack,
            entry: StackBase::aligned(1).unwrap(),
            call: StackBase::aligned(1).unwrap(),
            budget: 4,
        },
        transfers(&topology)
            .into_iter()
            .filter(|(reg, _)| [extended_low, extended_high, whole].contains(reg)),
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(plan.saved.slots().len(), 1);
    assert_eq!(plan.saved.slots()[0].reg, whole);
}

#[test]
fn alignment_padding_alone_consumes_the_unprobed_budget() {
    let stack = PReg::new(1, RegClass::GPR(16));
    let region = RegRegion::new(0, 0, 16);
    let topology = RegTopology::new([(stack, RegStorage::new(region, region))]).unwrap();
    for budget in [2, 3] {
        let result = ProbePreservation::plan(
            &topology,
            &[],
            &[],
            ProbeStack {
                reg: stack,
                entry: StackBase::aligned(12).unwrap().subtract(2),
                call: StackBase::congruent(6, 1).unwrap(),
                budget,
            },
            [],
            |_| Ok(()),
        );
        if budget == 2 {
            assert!(result.is_err());
        } else {
            let plan = result.unwrap();
            assert_eq!(plan.depth, 3);
            assert!(plan.saved.slots().is_empty());
        }
    }
}
