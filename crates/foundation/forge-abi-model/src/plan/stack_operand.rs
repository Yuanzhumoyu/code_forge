//! 从计划中的栈区坐标导出真实访存地址。预留区起点始终满足槽单位，不等于载荷地址。
use super::SlotPlacement;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackOperand {
    /// 包含 shadow、对齐空隙和端序偏移的调用点 SP 坐标。
    pub outgoing: u32,
    /// 与 outgoing 指向同一载荷，不包括物化序言时另外添加的帧平移。
    pub incoming: i32,
    /// 实际载体宽度；传引用时是指针而不是对象宽度。
    pub bytes: u32,
}

/// 起点、终点与槽单位取自相应参数区。载体可以占多个完整槽，槽并不要求为二次幂。
/// 命名小标量才应用槽尾策略；跨槽载体从预留区首字节开始，不移动后一个参数。
pub(super) fn operand(
    frame_base: i32,
    reserved_frame: i32,
    region: std::ops::Range<u32>,
    slot: u32,
    bytes: u32,
    placement: SlotPlacement,
    big_endian: bool,
) -> Option<StackOperand> {
    let start = u32::try_from(reserved_frame.checked_sub(frame_base)?).ok()?;
    if slot == 0 || !start.is_multiple_of(slot) {
        return None;
    }
    within(
        frame_base,
        reserved_frame,
        region,
        slot,
        bytes,
        placement,
        big_endian,
    )
}

// 已按所选变参规则分配的起点不一定是当前步长的整数倍（混合游标步长）。
pub(super) fn within(
    frame_base: i32,
    reserved_frame: i32,
    region: std::ops::Range<u32>,
    slot: u32,
    bytes: u32,
    placement: SlotPlacement,
    big_endian: bool,
) -> Option<StackOperand> {
    let start = u32::try_from(reserved_frame.checked_sub(frame_base)?).ok()?;
    if slot == 0 || bytes == 0 || start < region.start {
        return None;
    }
    let extent = bytes.checked_next_multiple_of(slot)?;
    let end = start.checked_add(extent)?;
    if end > region.end {
        return None;
    }
    // 复用变参槽的字节规则；只有单个不足槽宽的载体可能获得非零偏移。
    let bias = placement.payload_offset(big_endian, slot.max(bytes), bytes)?;
    let outgoing = start.checked_add(bias)?;
    let incoming = reserved_frame.checked_add(i32::try_from(bias).ok()?)?;
    i32::try_from(i64::from(frame_base) + i64::from(end)).ok()?;
    Some(StackOperand {
        outgoing,
        incoming,
        bytes,
    })
}
