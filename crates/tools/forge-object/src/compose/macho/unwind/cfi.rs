//! 按 DWARF 指令边界识别地址载体，不改写寄存器编号、规则或算术表达式。
//! 操作数布局参考 LLVM21.1.0 CFIProgram::parse；set_loc 使用目标地址宽度。
//! DWARF 5 §6.4.2 要求展开表达式独立于其他调试段，且不能循环引用当前 CFA。
use super::{Encoding, Input, Reader, error, reloc};
use forge_ir::IrError;

pub(super) fn prepare(
    file: &mut Input,
    original: &Input,
    section: usize,
    start: u64,
    reader: &mut Reader<'_>,
) -> Result<(), IrError> {
    while reader.offset < reader.end {
        let op = reader.byte()?;
        match op & 0xc0 {
            0x40 | 0xc0 => continue,
            0x80 => {
                reader.leb()?;
                continue;
            }
            _ => {}
        }
        match op {
            0 | 0x0a | 0x0b | 0x2c | 0x2d => {}
            1 => pointer(
                file,
                original,
                section,
                start,
                reader,
                Encoding::new(0, reader.address_size)?,
            )?,
            2 => {
                reader.integer(1)?;
            }
            3 => {
                reader.integer(2)?;
            }
            4 => {
                reader.integer(4)?;
            }
            0x1d => {
                reader.integer(8)?;
            }
            6..=8 | 0x0d | 0x0e | 0x2e => {
                reader.leb()?;
            }
            5 | 9 | 0x0c | 0x14 => {
                reader.leb()?;
                reader.leb()?;
            }
            0x11 | 0x12 | 0x15 | 0x2f => {
                reader.leb()?;
                reader.skip_signed_leb()?;
            }
            0x13 => reader.skip_signed_leb()?,
            0x30 | 0x31 => {
                reader.leb()?;
                if op == 0x30 {
                    reader.leb()?;
                } else {
                    reader.skip_signed_leb()?;
                }
                reader.leb()?;
            }
            0x0f | 0x10 | 0x16 => {
                if op != 0x0f {
                    reader.leb()?;
                }
                expression(file, original, section, start, reader)?;
            }
            _ => return Err(error("unsupported Mach-O CFI opcode")),
        }
    }
    Ok(())
}

fn pointer(
    file: &mut Input,
    original: &Input,
    section: usize,
    start: u64,
    reader: &mut Reader<'_>,
    encoding: Encoding,
) -> Result<(), IrError> {
    let offset = reader.offset;
    encoding.value(reader)?;
    let target = reloc::target(original, section, offset, encoding, reader.endian)?.0;
    reloc::pointer(
        file,
        section,
        (start, offset),
        target,
        encoding,
        false,
        reader.endian,
    )
}

fn expression(
    file: &mut Input,
    original: &Input,
    section: usize,
    start: u64,
    reader: &mut Reader<'_>,
) -> Result<(), IrError> {
    let end = reader.augmentation_end()?;
    let outer = reader.end;
    reader.end = end;
    // entry_value 的嵌套块使用显式边界栈，畸形输入不能耗尽宿主调用栈。
    let mut ends = Vec::new();
    loop {
        if reader.offset == reader.end {
            if let Some(end) = ends.pop() {
                reader.end = end;
                continue;
            }
            break;
        }
        match reader.byte()? {
            3 => pointer(
                file,
                original,
                section,
                start,
                reader,
                Encoding::new(0, reader.address_size)?,
            )?,
            6
            | 0x12..=0x14
            | 0x16..=0x22
            | 0x24..=0x27
            | 0x29..=0x2e
            | 0x30..=0x6f
            | 0x96
            | 0x9b
            | 0x9f
            | 0xe0
            | 0xf0 => {}
            8 | 9 | 0x15 | 0x94 | 0x95 => {
                reader.integer(1)?;
            }
            0x0a | 0x0b | 0x28 | 0x2f => {
                reader.integer(2)?;
            }
            0x0c | 0x0d => {
                reader.integer(4)?;
            }
            0x0e | 0x0f => {
                reader.integer(8)?;
            }
            0x10 | 0x23 | 0x90 | 0x93 => {
                reader.leb()?;
            }
            0x11 | 0x70..=0x8f => reader.skip_signed_leb()?,
            0x92 => {
                reader.leb()?;
                reader.skip_signed_leb()?;
            }
            0x9d => {
                reader.leb()?;
                reader.leb()?;
            }
            0x9e => {
                reader.offset = reader.augmentation_end()?;
            }
            0xa3 | 0xf3 => {
                let end = reader.augmentation_end()?;
                ends.push(reader.end);
                reader.end = end;
            }
            0xf1 => {
                let encoding = reader.encoding()?;
                pointer(file, original, section, start, reader, encoding)?;
            }
            // 类型运算（包括 convert 的零类型和 GNU 扩展）不能成为 CFI 的调试段依赖。
            // fbreg 需要函数 DIE 的 frame_base，push_object_address 没有对象上下文，
            // call_frame_cfa 会循环计算当前 CFA；不把能够跳过操作数当成能够交付其语义。
            // 未知扩展缺少长度契约，同样必须拒绝。
            _ => {
                return Err(error(
                    "unsupported or context-dependent CFI expression opcode",
                ));
            }
        }
    }
    reader.end = outer;
    Ok(())
}
