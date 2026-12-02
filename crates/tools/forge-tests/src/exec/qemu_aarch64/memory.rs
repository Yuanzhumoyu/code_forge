//! virt 客体的 EL1 身份映射与只读权限；ELF 的 PF_R 本身不保护裸机 RAM。
use super::{ENTRY, RAM_MIB, mov_imm, w};
use crate::exec::image::LinkedImage;

const PAGE: usize = 4096;
const BLOCK: u64 = 2 * 1024 * 1024;
const NORMAL: u64 = (1 << 10) | (3 << 8); // AF=1、Inner Shareable、MAIR[0]。

pub(super) struct Map {
    pub root: u64,
    pub vectors: u64,
}

fn address(out: &mut Vec<u8>, rd: u32, value: u64) {
    // 前后两遍都占四条指令；根表和异常向量地址不会改变参数槽或调用字段的位置。
    for hw in 0..4 {
        w(
            out,
            (if hw == 0 { 0xd280_0000 } else { 0xf280_0000 })
                | (hw << 21)
                | (((value >> (hw * 16)) as u32 & 0xffff) << 5)
                | rd,
        );
    }
}

pub(super) fn setup(out: &mut Vec<u8>, root: u64, vectors: u64) {
    address(out, 9, vectors);
    w(out, 0xd518_c009); // msr vbar_el1,x9
    address(out, 9, root);
    w(out, 0xd518_2009); // msr ttbr0_el1,x9
    mov_imm(out, 9, 0x00ff); // MAIR[0] normal WB、MAIR[1] Device-nGnRnE。
    w(out, 0xd518_a209);
    // 39 位 VA 从 L1 起步；4 KiB 页，关闭 TTBR1。地址宽度是此具体客体配置，
    // 与被测 IR 的整数或指针分类无关。页表遍历缓存采用 WB、Inner Shareable。
    mov_imm(out, 9, 25 | (1 << 8) | (1 << 10) | (3 << 12) | (1 << 23));
    w(out, 0xd518_2049); // msr tcr_el1,x9
    w(out, 0xd503_3f9f); // dsb sy：先公布已经初始化的页表。
    w(out, 0xd508_871f); // tlbi vmalle1
    w(out, 0xd503_3f9f);
    w(out, 0xd503_3fdf); // isb
    w(out, 0xd538_1009); // mrs x9,sctlr_el1
    mov_imm(out, 10, 1);
    w(out, 0xaa0a_0129); // orr x9,x9,x10：打开 MMU，保留既有 SCTLR 位。
    w(out, 0xd518_1009);
    w(out, 0xd503_3fdf);
}

fn page(out: &mut Vec<u8>, budget: usize) -> Result<usize, String> {
    let start = out
        .len()
        .checked_add(PAGE - 1)
        .map(|v| v & !(PAGE - 1))
        .ok_or("aarch64 translation table alignment overflow")?;
    let end = start
        .checked_add(PAGE)
        .filter(|&v| v <= budget)
        .ok_or("aarch64 translation tables exceed guest resource budget")?;
    out.resize(end, 0);
    Ok(start)
}

fn descriptor(bytes: &mut [u8], table: usize, index: usize, value: u64) {
    bytes[table + index * 8..table + index * 8 + 8].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn append(image: &mut LinkedImage<'_>, budget: usize) -> Result<Map, String> {
    let vectors = page(&mut image.bytes, budget)?;
    let root = page(&mut image.bytes, budget)?;
    let level2 = page(&mut image.bytes, budget)?;
    // 0..1 GiB 身份映射为 Device，允许 UART 和 semihosting 支持访问设备。
    descriptor(&mut image.bytes, root, 0, (1 << 10) | (1 << 2) | 1);
    descriptor(&mut image.bytes, root, 1, (ENTRY + level2 as u64) | 3);
    let read_only_end = ENTRY + image.read_only_end as u64;
    for index in 0..(RAM_MIB * 1024 * 1024 / BLOCK) as usize {
        let start = ENTRY + index as u64 * BLOCK;
        if start < read_only_end {
            let level3 = page(&mut image.bytes, budget)?;
            descriptor(&mut image.bytes, level2, index, (ENTRY + level3 as u64) | 3);
            for entry in 0..512 {
                let address = start + (entry * PAGE) as u64;
                // AP=10：EL1 只读、EL0 不可访问；只保护完整分离的页，不把同页
                // 可写对象一起封住。重定位已经完成，随后才打开翻译与权限检查。
                let access = if address < read_only_end { 2 << 6 } else { 0 };
                descriptor(
                    &mut image.bytes,
                    level3,
                    entry,
                    address | NORMAL | access | 3,
                );
            }
        } else {
            descriptor(&mut image.bytes, level2, index, start | NORMAL | 1);
        }
    }
    let mut handlers = vec![0; PAGE];
    let handler = 2048;
    for slot in 0..16 {
        let at = slot * 128;
        let offset = (handler - at) / 4;
        handlers[at..at + 4].copy_from_slice(&(0x1400_0000 | offset as u32).to_le_bytes());
    }
    let mut report = Vec::new();
    w(&mut report, 0xd538_520c); // mrs x12,esr_el1
    super::report(
        &mut report,
        crate::exec::guest_result::ERROR_HEADER,
        0xaa0c_03ea,
    );
    if report.len() > PAGE - handler {
        return Err("aarch64 exception report exceeds vector allocation".into());
    }
    handlers[handler..handler + report.len()].copy_from_slice(&report);
    image.bytes[vectors..vectors + PAGE].copy_from_slice(&handlers);
    Ok(Map {
        root: ENTRY + root as u64,
        vectors: ENTRY + vectors as u64,
    })
}
