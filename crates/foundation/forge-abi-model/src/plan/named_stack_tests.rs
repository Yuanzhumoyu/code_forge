use super::*;
#[test]
fn coordinate_systems_and_reservations() {
    use SlotPlacement::*;
    use stack_operand::operand;
    for slot in [3u32, 4, 8, 16] {
        let first = slot * 2;
        for size in 1..=slot * 3 {
            let extent = size.div_ceil(slot) * slot;
            let base = 5;
            for big in [false, true] {
                for policy in [Start, LeastSignificant] {
                    // 模拟两个相邻预留区：舍弃尾填充不会移动下一个载体。
                    let delta = if policy == LeastSignificant && big && size < slot {
                        slot - size
                    } else {
                        0
                    };
                    for ordinal in 0..2 {
                        let at = first + ordinal * extent;
                        let q = operand(
                            base,
                            base + at as i32,
                            first..first + 2 * extent,
                            slot,
                            size,
                            policy,
                            big,
                        )
                        .unwrap();
                        assert_eq!(
                            (q.outgoing, q.incoming, q.bytes),
                            (at + delta, base + (at + delta) as i32, size)
                        );
                    }
                }
            }
        }
    }
    // 越过 shadow、变参分界、传出区末尾、帧上限或 u32 的舍入上限必须拒绝。
    for (base, at, start, end, unit, size) in [
        (0, 0, 1, 8, 8, 1),
        (0, 4, 0, 16, 8, 1),
        (5, 4, 0, 8, 8, 1),
        (0, 0, 0, 7, 8, 1),
        (0, 0, 0, 8, 0, 1),
        (0, 0, 0, 8, 8, 0),
        (0, 0, 0, u32::MAX, 8, u32::MAX),
        (i32::MAX - 4, i32::MAX - 4, 0, 8, 8, 4),
        (0, 8, 0, 16, 8, 9),
    ] {
        assert!(operand(base, at, start..end, unit, size, LeastSignificant, true).is_none());
    }
}
