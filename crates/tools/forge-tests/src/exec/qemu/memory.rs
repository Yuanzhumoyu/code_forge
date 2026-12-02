//! 此执行器运行于机器模式：PMP 必须置 L 位，未锁定权限不会约束 M-mode。
use super::{ENTRY, inst_addi, inst_li64};

pub(super) fn fixed_address(out: &mut Vec<u8>, rd: u32, value: u64) {
    let end = out.len() + 32;
    out.extend(inst_li64(rd, value as i64));
    while out.len() < end {
        out.extend(inst_addi(0, 0, 0));
    }
}

pub(super) fn csr(out: &mut Vec<u8>, number: u32, source: u32) {
    out.extend((0x73 | (1 << 12) | (source << 15) | (number << 20)).to_le_bytes());
}

pub(super) fn setup(out: &mut Vec<u8>, read_only_end: u64) {
    assert!(read_only_end.is_multiple_of(4096));
    // TOR 的下界来自前一 pmpaddr。第零项关闭，仅提供 RAM 起点；设备地址在 RAM
    // 之外，仍由机器模式访问。第一项锁定 R+X，第二项锁定 R+W，并覆盖完整 RAM。
    for (number, value) in [
        (0x3b0, ENTRY >> 2),
        (0x3b1, read_only_end >> 2),
        (0x3b2, (ENTRY + 128 * 1024 * 1024) >> 2),
        (0x3a0, 0x008b_8d00),
    ] {
        fixed_address(out, 6, value); // t1：li64 的内部暂存 t0 不与目的寄存器冲突。
        csr(out, number, 6);
    }
}
