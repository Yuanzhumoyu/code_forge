//! 通用对象层消费真实帧事件，生成DWARF CIE v4及FDE；不查询ISA名或宿主位宽。
//! 地址载体来自每个函数的捕获目标，列宽和CFA坐标来自其CFI契约。
use crate::{DebugRelocation, DebugSection, ObjectInput};
use forge_codegen::{CfiEntry, CfiOp, FunctionCfi};
use forge_ir::Endianness;

const DW_CFA_DEF_CFA: u8 = 0x0c;
const DW_CFA_ADVANCE_LOC: u8 = 0x40;
const DW_CFA_ADVANCE_LOC1: u8 = 0x02;
const DW_CFA_NOP: u8 = 0x00;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Encoding {
    address_size: u8,
    endian: Endianness,
}

impl Encoding {
    fn new(bits: u32, endian: Endianness) -> Result<Self, String> {
        if bits == 0 || bits > 64 || !bits.is_multiple_of(8) {
            return Err("CFI address width exceeds the byte-addressed carrier".into());
        }
        Ok(Self {
            address_size: (bits / 8) as u8,
            endian,
        })
    }
    fn u16(self, value: u16) -> [u8; 2] {
        match self.endian {
            Endianness::Little => value.to_le_bytes(),
            Endianness::Big => value.to_be_bytes(),
        }
    }
    fn u32(self, value: u32) -> [u8; 4] {
        match self.endian {
            Endianness::Little => value.to_le_bytes(),
            Endianness::Big => value.to_be_bytes(),
        }
    }
    fn address(self, bytes: &mut Vec<u8>, value: u64) {
        let width = usize::from(self.address_size);
        match self.endian {
            Endianness::Little => bytes.extend_from_slice(&value.to_le_bytes()[..width]),
            Endianness::Big => bytes.extend_from_slice(&value.to_be_bytes()[8 - width..]),
        }
    }
}

struct Frame<'a> {
    target: Encoding,
    symbol: &'a str,
    size: u64,
    cfi: &'a FunctionCfi,
}

/// 帧描述借用本次对象的真实定义；无需前端收集第二份名称、尺寸或CFI副本。
pub(crate) fn frame_sections(
    input: &ObjectInput<'_>,
    group_of: impl Fn(&str) -> Option<usize>,
) -> Result<Vec<(Option<usize>, DebugSection)>, forge_ir::IrError> {
    // 每份帧贡献与所属原生组共享生存期；组外函数仍共用一个普通帧段。
    let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
    for function in &input.functions {
        if let Some(body) = function.body
            && let Some(cfi) = &body.cfi
        {
            if body.target.endian() != input.endianness {
                return Err(forge_ir::IrError::Emit(
                    "CFI function and object endianness differ".into(),
                ));
            }
            groups
                .entry(group_of(function.name))
                .or_default()
                .push(Frame {
                    target: Encoding::new(body.target.pointer_bits(), body.target.endian())
                        .map_err(forge_ir::IrError::Emit)?,
                    symbol: function.name,
                    size: body.code.len() as u64,
                    cfi,
                });
        }
    }
    groups
        .into_iter()
        .map(|(owner, frames)| {
            let (data, relocations) = encode_frames(frames).map_err(forge_ir::IrError::Emit)?;
            Ok((
                owner,
                DebugSection {
                    name: ".debug_frame".into(),
                    data,
                    relocations,
                },
            ))
        })
        .collect()
}

/// CIE v4 显式携带地址宽度、ULEB 返回列和字节单位；相同入口契约复用 CIE。
/// 每函数 FDE 消费发射事件，覆盖序言与尾声；没有契约的函数不产 FDE。
/// CIE 引用使用 DWARF32 段偏移重定位，函数地址使用目标地址宽度。
fn encode_frames<'a>(
    frames: impl IntoIterator<Item = Frame<'a>>,
) -> Result<(Vec<u8>, Vec<DebugRelocation>), String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut relocs: Vec<DebugRelocation> = Vec::new();
    let mut entries: Vec<(Encoding, &CfiEntry, usize)> = Vec::new();
    for Frame {
        target,
        symbol: sym,
        size,
        cfi,
    } in frames
    {
        if sym.is_empty() {
            return Err("CFI symbol must not be empty".into());
        }
        let max_address = u64::MAX >> (64 - u32::from(target.address_size) * 8);
        if size > max_address {
            return Err("CFI function exceeds target address width".into());
        }
        cfi.validate(size)?;
        let cie = &cfi.entry;
        let cie_pos = if let Some((_, _, pos)) = entries
            .iter()
            .find(|(encoding, entry, _)| *encoding == target && *entry == cie)
        {
            *pos
        } else {
            let cie_pos = buf.len();
            buf.extend_from_slice(&target.u32(0)); // length 占位（写完回填）
            buf.extend_from_slice(&target.u32(u32::MAX)); // CIE id（32 位格式全 1）
            buf.push(4); // CIE v4 显式编码目标地址宽度；返回列使用 ULEB128。
            buf.push(0); // augmentation = ""（空字符串，含 NUL）
            buf.push(target.address_size);
            buf.push(0); // segment selector size
            buf.push(1); // code_alignment_factor (uleb) = 1
            // 字节单位不要求保存槽宽度一致，也能表达非字长倍数的偏移。
            encode_sleb128(&mut buf, 1);
            encode_uleb128(&mut buf, u64::from(cie.return_register));
            push_cfi_op(
                &mut buf,
                &CfiOp::DefCfa {
                    register: cie.stack_register,
                    offset: cie.cfa_offset,
                },
            );
            if let Some(offset) = cie.return_offset {
                push_cfi_op(
                    &mut buf,
                    &CfiOp::SaveReg {
                        register: cie.return_register,
                        offset,
                        bytes: cie.return_bytes,
                        register_bytes: cie.return_bytes,
                    },
                );
            } else {
                push_cfi_op(&mut buf, &CfiOp::SameValue(cie.return_register));
            }
            pad_frame_entry(target, &mut buf, cie_pos);
            backfill_frame_length(target, &mut buf, cie_pos)?;
            entries.push((target, cie, cie_pos));
            cie_pos
        };
        let entry_pos = buf.len(); // length 字段起点
        buf.extend_from_slice(&target.u32(0)); // length 占位
        relocs.push(DebugRelocation::section_offset(
            buf.len(),
            4,
            ".debug_frame",
            i64::try_from(cie_pos).map_err(|_| "CFI CIE offset exceeds relocation carrier")?,
        ));
        buf.extend_from_slice(&target.u32(0)); // .debug_frame CIE_pointer 是段偏移
        // initial_location 按目标地址宽度编码；函数起点的 addend=0 只存于引用记录。
        let loc_pos = buf.len();
        target.address(&mut buf, 0);
        relocs.push(DebugRelocation::address(
            loc_pos,
            target.address_size,
            sym,
            0,
        ));
        // address_range = 函数代码字节（fn_sizes，与 .debug_info high_pc 同源）
        target.address(&mut buf, size);
        let mut prev = 0u64;
        for (off, ops) in &cfi.rows {
            push_advance_loc(target, &mut buf, u64::from(*off) - prev);
            prev = u64::from(*off);
            for op in ops {
                push_cfi_op(&mut buf, op);
            }
        }
        pad_frame_entry(target, &mut buf, entry_pos);
        backfill_frame_length(target, &mut buf, entry_pos)?;
    }
    Ok((buf, relocs))
}

/// DW_CFA_advance_loc：推到 delta 之后（delta 以 code_align=1 计字节）。
fn push_advance_loc(target: Encoding, buf: &mut Vec<u8>, delta: u64) {
    if delta == 0 {
        return;
    }
    if delta < 64 {
        buf.push(DW_CFA_ADVANCE_LOC | delta as u8);
    } else if delta <= u8::MAX as u64 {
        buf.push(DW_CFA_ADVANCE_LOC1);
        buf.push(delta as u8);
    } else if delta <= u16::MAX as u64 {
        buf.push(0x03); // DW_CFA_advance_loc2
        buf.extend_from_slice(&target.u16(delta as u16));
    } else {
        buf.push(0x04); // DW_CFA_advance_loc4
        buf.extend_from_slice(&target.u32(delta as u32));
    }
}

/// 编码一条 CFI 规则（DWARF5 §6.4.2 操作码）。
fn push_cfi_op(buf: &mut Vec<u8>, op: &CfiOp) {
    match op {
        CfiOp::DefCfa { register, offset } => {
            if *offset >= 0 {
                buf.push(DW_CFA_DEF_CFA);
                encode_uleb128(buf, u64::from(*register));
                encode_uleb128(buf, *offset as u64);
            } else {
                buf.push(0x12); // DW_CFA_def_cfa_sf
                encode_uleb128(buf, u64::from(*register));
                encode_sleb128(buf, *offset);
            }
        }
        CfiOp::SaveReg {
            register,
            offset,
            bytes,
            register_bytes,
        } => {
            if bytes == register_bytes {
                buf.push(0x11); // DW_CFA_offset_extended_sf，data_align = 1
                encode_uleb128(buf, u64::from(*register));
                encode_sleb128(buf, *offset);
            } else {
                // DW_CFA 的寄存器规则描述整列。DW_OP_piece 组合位置不能当作
                // CFA 地址表达式（GDB 实证报 synthetic pointer 越界）。保留产物中
                // 的精确视图宽度，当前 DWARF 消费者将不完整列标为 unavailable，
                // 绝不能用普通 offset 让调试器越过实际保存槽读取相邻内存。
                buf.push(0x07); // DW_CFA_undefined
                encode_uleb128(buf, u64::from(*register));
            }
        }
        CfiOp::SameValue(register) => {
            buf.push(0x08);
            encode_uleb128(buf, u64::from(*register));
        }
        CfiOp::Undefined(register) => {
            buf.push(0x07);
            encode_uleb128(buf, u64::from(*register));
        }
        CfiOp::RememberState => buf.push(0x0a),
        CfiOp::RestoreState => buf.push(0x0b),
    }
}

/// 条目按目标地址字节宽度补齐；pad 字节为 DW_CFA_nop。
fn pad_frame_entry(target: Encoding, buf: &mut Vec<u8>, entry_pos: usize) {
    let total = buf.len() - entry_pos;
    let align = usize::from(target.address_size);
    let pad = (align - (total % align)) % align;
    for _ in 0..pad {
        buf.push(DW_CFA_NOP);
    }
}

/// 回填 CIE/FDE 的 length 字段（= 从 entry_pos 起除 length 外全部字节）。
fn backfill_frame_length(target: Encoding, buf: &mut [u8], entry_pos: usize) -> Result<(), String> {
    let len =
        u32::try_from(buf.len() - entry_pos - 4).map_err(|_| "CFI entry exceeds DWARF32 length")?;
    if len >= 0xfffffff0 {
        return Err("CFI entry uses reserved DWARF32 length".into());
    }
    buf[entry_pos..entry_pos + 4].copy_from_slice(&target.u32(len));
    Ok(())
}

/// 编码 SLEB128。
fn encode_sleb128(buf: &mut Vec<u8>, mut v: i64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
        buf.push(byte | if done { 0 } else { 0x80 });
        if done {
            break;
        }
    }
}

/// 编码 ULEB128（DW_CFA 操作数 / advance_pc delta 用）。
fn encode_uleb128(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        buf.push(byte | if v == 0 { 0 } else { 0x80 });
        if v == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEST_TARGET: Encoding = Encoding {
        address_size: 8,
        endian: Endianness::Little,
    };
    fn gen_debug_frame(
        target: Encoding,
        functions: &[(String, u64, FunctionCfi)],
    ) -> Result<(Vec<u8>, Vec<DebugRelocation>), String> {
        encode_frames(functions.iter().map(|(symbol, size, cfi)| Frame {
            target,
            symbol,
            size: *size,
            cfi,
        }))
    }
    fn read(bytes: &[u8], endian: Endianness) -> u64 {
        match endian {
            Endianness::Little => bytes.iter().rev().fold(0, |n, b| (n << 8) | u64::from(*b)),
            Endianness::Big => bytes.iter().fold(0, |n, b| (n << 8) | u64::from(*b)),
        }
    }
    fn leb(bytes: &[u8], at: &mut usize, signed: bool) -> u64 {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if signed && byte & 0x40 != 0 && shift < 64 {
                    value |= u64::MAX << shift;
                }
                return value;
            }
        }
    }
    #[test]
    fn empty_frames_and_invalid_address_widths_are_checked() {
        for bits in [0, 1, 7, 65, 72] {
            assert!(Encoding::new(bits, Endianness::Little).is_err());
        }
        for bits in [8, 16, 24, 32, 40, 48, 56, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                let target = Encoding::new(bits, endian).unwrap();
                assert!(gen_debug_frame(target, &[]).unwrap().0.is_empty());
            }
        }
    }

    #[test]
    fn identical_entry_rules_keep_distinct_target_address_encodings() {
        let cfi = FunctionCfi {
            entry: CfiEntry {
                stack_register: 2,
                frame_register: None,
                return_register: 1,
                cfa_offset: 0,
                return_offset: None,
                return_bytes: 8,
            },
            rows: vec![],
        };
        for endian in [Endianness::Little, Endianness::Big] {
            let (bytes, relocations) = encode_frames([32, 64].into_iter().map(|bits| Frame {
                target: Encoding::new(bits, endian).unwrap(),
                symbol: if bits == 32 { "narrow" } else { "wide" },
                size: 7,
                cfi: &cfi,
            }))
            .unwrap();
            let cies: Vec<_> = relocations
                .iter()
                .filter(|reloc| matches!(reloc.target, crate::DebugTarget::Section(_)))
                .collect();
            assert_eq!(cies.len(), 2);
            assert_ne!(
                cies[0].addend, cies[1].addend,
                "相同寄存器契约不能覆盖不同地址编码"
            );
            for (reloc, width) in cies.iter().zip([4, 8]) {
                assert_eq!(bytes[reloc.addend as usize + 10], width);
            }
            let widths: Vec<_> = relocations
                .iter()
                .filter_map(|reloc| {
                    matches!(reloc.target, crate::DebugTarget::Symbol(_)).then_some(reloc.width)
                })
                .collect();
            assert_eq!(widths, [4, 8]);
        }
    }
    fn resolve_addresses(
        mut data: Vec<u8>,
        relocs: Vec<DebugRelocation>,
    ) -> (Vec<u8>, Vec<(usize, String)>) {
        let mut addresses = Vec::new();
        for reloc in relocs {
            if let crate::DebugTarget::Symbol(name) = reloc.target {
                let start = reloc.offset;
                let end = start + usize::from(reloc.width);
                assert!(data[start..end].iter().all(|byte| *byte == 0));
                data[start..end]
                    .copy_from_slice(&reloc.addend.to_le_bytes()[..usize::from(reloc.width)]);
                addresses.push((start, name));
            }
        }
        (data, addresses)
    }

    #[test]
    fn frames_structurally_decodes() {
        // 独立解码最终 CIE/FDE 字节；规则来自显式契约，不依赖特定机器码前缀。
        let mut cfi_a = FunctionCfi {
            entry: CfiEntry {
                stack_register: 7,
                frame_register: Some(6),
                return_register: 16,
                cfa_offset: 8,
                return_offset: Some(-8),
                return_bytes: 8,
            },
            rows: vec![
                (
                    1,
                    vec![
                        CfiOp::DefCfa {
                            register: 7,
                            offset: 16,
                        },
                        CfiOp::SaveReg {
                            register: 6,
                            offset: -16,
                            bytes: 8,
                            register_bytes: 8,
                        },
                    ],
                ),
                (
                    4,
                    vec![CfiOp::DefCfa {
                        register: 6,
                        offset: 16,
                    }],
                ),
            ],
        };
        for (n, (pc, register)) in [
            (5, 3),
            (6, 5),
            (7, 4),
            (9, 12),
            (11, 13),
            (13, 14),
            (15, 15),
        ]
        .into_iter()
        .enumerate()
        {
            cfi_a.rows.push((
                pc,
                vec![CfiOp::SaveReg {
                    register,
                    offset: -24 - n as i64 * 8,
                    bytes: 8,
                    register_bytes: 8,
                }],
            ));
        }
        let cfi_b = cfi_a.clone();
        let fns: Vec<(String, u64, FunctionCfi)> = vec![
            ("f_alpha".to_string(), 40u64, cfi_a),
            ("f_beta".to_string(), 16u64, cfi_b),
        ];
        let (bytes, relocs) = gen_debug_frame(TEST_TARGET, &fns).unwrap();
        let (bytes, relocs) = resolve_addresses(bytes, relocs);
        assert_eq!(relocs.len(), 2, "one FDE reloc per fn");
        assert_eq!(relocs[0].1, "f_alpha");
        assert_eq!(relocs[1].1, "f_beta");

        let mut p = 0usize;
        let rd_u32 = |p: &mut usize| {
            let v = u32::from_le_bytes(bytes[*p..*p + 4].try_into().unwrap());
            *p += 4;
            v
        };
        let rd_uleb = |p: &mut usize| {
            let mut v = 0u64;
            let mut sh = 0;
            loop {
                let b = bytes[*p];
                *p += 1;
                v |= ((b & 0x7f) as u64) << sh;
                if b & 0x80 == 0 {
                    break;
                }
                sh += 7;
            }
            v
        };
        let rd_sleb = |p: &mut usize| {
            let mut value = 0i64;
            let mut shift = 0;
            loop {
                let byte = bytes[*p];
                *p += 1;
                value |= i64::from(byte & 0x7f) << shift;
                shift += 7;
                if byte & 0x80 == 0 {
                    if byte & 0x40 != 0 && shift < 64 {
                        value |= !0 << shift;
                    }
                    return value;
                }
            }
        };

        // ── CIE ──
        let cie_len = rd_u32(&mut p);
        let cie_end = p + cie_len as usize;
        assert_eq!(&bytes[p..p + 4], &[0xFF, 0xFF, 0xFF, 0xFF], "CIE id");
        p += 4;
        assert_eq!(bytes[p], 4, "CIE version 4");
        p += 1;
        assert_eq!(bytes[p], 0, "augmentation empty");
        p += 1;
        assert_eq!(&bytes[p..p + 2], &[8, 0], "target address and segment size");
        p += 2;
        assert_eq!(bytes[p], 1, "code_align = 1");
        p += 1;
        assert_eq!(bytes[p], 1, "data_align = 1 byte");
        p += 1;
        assert_eq!(rd_uleb(&mut p), 16, "RA column 16（DWARF x86-64；gcc=32）");
        // 初始规则：def_cfa rsp 8 + offset RA 列（0x90）@ CFA-8（操作数 1）
        assert_eq!(bytes[p], 0x0c, "DW_CFA_def_cfa");
        p += 1;
        assert_eq!(rd_uleb(&mut p), 7, "cfa reg rsp");
        assert_eq!(rd_uleb(&mut p), 8, "cfa offset 8");
        assert_eq!(bytes[p], 0x11, "DW_CFA_offset_extended_sf");
        p += 1;
        assert_eq!(rd_uleb(&mut p), 16);
        assert_eq!(rd_sleb(&mut p), -8, "RA @ CFA-8");
        // 对齐 pad（NOP）到条目总长 % 8 == 0
        while p < cie_end {
            assert_eq!(bytes[p], DW_CFA_NOP, "CIE pad nop");
            p += 1;
        }
        assert_eq!(cie_end % 8, 0, "CIE entry 8-aligned（gcc 同款）");
        assert_eq!(cie_len as usize, cie_end - 4, "length covers entry");

        // ── FDE（每函数：length / cie_ptr / loc占位+reloc / range / 行流）──
        // 解码器状态：继承 CIE 初始（cfa_reg=rsp, off=8），FDE 行流增量更新。
        let mut cfa_reg = 7u8;
        let mut cfa_off = 8u64;
        let mut saves: std::collections::HashMap<u8, i64> = Default::default();
        for (i, (sym, want_size, _)) in fns.iter().enumerate() {
            let fde_start = p;
            let fde_len = rd_u32(&mut p);
            let fde_end = p + fde_len as usize;
            assert_eq!(rd_u32(&mut p), 0, "CIE_pointer = 0（首个 CIE）");
            assert_eq!(
                p, relocs[i].0,
                "initial_location placeholder 与 reloc 位置一致 ({sym})"
            );
            assert_eq!(&bytes[p..p + 8], &[0u8; 8], "initial_location 占位 0");
            p += 8;
            let range = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
            p += 8;
            assert_eq!(range, *want_size, "address_range = fn size ({sym})");
            // 行流解码：advance_loc（主/长形式）+ def_cfa_offset（0x0e）/
            // def_cfa_register（0x0d）/ offset（0x80|reg）——状态机直到条目尾
            let mut loc = 0u64;
            while p < fde_end {
                let op = bytes[p];
                p += 1;
                match op {
                    0x40..=0x7f => loc += u64::from(op & 0x3f),
                    0x02 => {
                        loc += u64::from(bytes[p]);
                        p += 1;
                    }
                    0x0c => {
                        cfa_reg = rd_uleb(&mut p) as u8;
                        cfa_off = rd_uleb(&mut p);
                    }
                    0x11 => {
                        let reg = rd_uleb(&mut p) as u8;
                        saves.insert(reg, rd_sleb(&mut p));
                    }
                    0x00 => break, // pad nop（对齐补丁，行流结束）
                    other => panic!("unexpected CFA opcode {other:#x} at {p}"),
                }
            }
            assert_eq!(loc, 15, "行流推进到 prologue 末（15）({sym})");
            while p < fde_end {
                assert_eq!(bytes[p], DW_CFA_NOP, "FDE pad nop");
                p += 1;
            }
            assert_eq!(p, fde_end, "FDE 行流精确消费到条目边界");
            assert_eq!((fde_end - fde_start) % 8, 0, "FDE entry 8-aligned");
        }
        assert_eq!(p, bytes.len(), "整个 .debug_frame 精确消费");
        // 独立解码终态：CFA=rbp(6)+16，保存地址直接使用有符号字节坐标。
        assert_eq!(cfa_reg, 6, "CFA = rbp");
        assert_eq!(cfa_off, 16, "CFA = rbp + 16（8 返回 + 8 保存 rbp）");
        let want_saves: std::collections::HashMap<u8, i64> = [
            (6, -16),
            (3, -24),
            (5, -32),
            (4, -40),
            (12, -48),
            (13, -56),
            (14, -64),
            (15, -72),
        ]
        .into_iter()
        .collect();
        assert_eq!(saves, want_saves, "全部 callee-saved 保存槽到位");
    }

    #[test]
    fn cfi_entry_rules_and_long_advances_follow_target() {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = Encoding::new(64, endian).unwrap();
            let (bytes, relocs) = gen_debug_frame(
                target,
                &[(
                    "f".into(),
                    80000,
                    FunctionCfi {
                        entry: CfiEntry {
                            stack_register: 31,
                            frame_register: Some(29),
                            return_register: 30,
                            cfa_offset: 0,
                            return_offset: None,
                            return_bytes: 8,
                        },
                        rows: vec![],
                    },
                )],
            )
            .unwrap();
            let fde = 4 + read(&bytes[..4], endian) as usize;
            assert_eq!(
                relocs,
                [
                    DebugRelocation::section_offset(fde + 4, 4, ".debug_frame", 0),
                    DebugRelocation::address(fde + 8, 8, "f", 0),
                ]
            );
            assert_eq!(
                &bytes[8..20],
                &[4, 0, 8, 0, 1, 1, 30, 0x0c, 31, 0, 0x08, 30]
            );
            for delta in [63, 64, 127, 128, 255, 256, 65535, 65536, u32::MAX as u64] {
                let mut encoded = vec![];
                push_advance_loc(target, &mut encoded, delta);
                let decoded = match encoded[0] {
                    op if op & 0xc0 == 0x40 => u64::from(op & 0x3f),
                    2 => {
                        assert_eq!(encoded.len(), 2);
                        u64::from(encoded[1])
                    }
                    3 => {
                        assert_eq!(encoded.len(), 3);
                        read(&encoded[1..], endian)
                    }
                    4 => {
                        assert_eq!(encoded.len(), 5);
                        read(&encoded[1..], endian)
                    }
                    op => panic!("invalid CFI opcode {op}"),
                };
                assert_eq!(decoded, delta);
            }
        }
    }

    #[test]
    fn arbitrary_columns_mixed_contracts_and_partial_registers_are_encoded() {
        for bits in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                let target = Encoding::new(bits, endian).unwrap();
                let entry = CfiEntry {
                    stack_register: 807,
                    frame_register: Some(706),
                    return_register: 900,
                    cfa_offset: -3,
                    return_offset: Some(5),
                    return_bytes: (bits / 8) as u16,
                };
                let first = FunctionCfi {
                    entry: entry.clone(),
                    rows: vec![(
                        3,
                        vec![
                            CfiOp::SaveReg {
                                register: 1200,
                                offset: -7,
                                bytes: 2,
                                register_bytes: 4,
                            },
                            CfiOp::RememberState,
                            CfiOp::SameValue(1200),
                            CfiOp::RestoreState,
                        ],
                    )],
                };
                let second = FunctionCfi {
                    entry: CfiEntry {
                        return_offset: None,
                        ..entry
                    },
                    rows: vec![],
                };
                let (bytes, relocations) = gen_debug_frame(
                    target,
                    &[("a".into(), 30, first.clone()), ("b".into(), 20, second)],
                )
                .unwrap();
                let cie_refs: Vec<_> = relocations
                    .iter()
                    .filter(|r| matches!(&r.target, crate::DebugTarget::Section(_)))
                    .collect();
                assert_eq!(cie_refs.len(), 2);
                assert_ne!(
                    cie_refs[0].addend, cie_refs[1].addend,
                    "different entry contracts need different CIEs"
                );
                for r in cie_refs {
                    let p = r.addend as usize + 8;
                    assert_eq!(&bytes[p..p + 6], &[4, 0, (bits / 8) as u8, 0, 1, 1]);
                    let mut p = p + 6;
                    assert_eq!(leb(&bytes, &mut p, false), 900);
                    assert_eq!(bytes[p], 0x12);
                    p += 1;
                    assert_eq!(leb(&bytes, &mut p, false), 807);
                    assert_eq!(leb(&bytes, &mut p, true) as i64, -3);
                }
                let mut op = vec![];
                push_cfi_op(&mut op, &first.rows[0].1[0]);
                let mut p = 1;
                assert_eq!(
                    op[0], 0x07,
                    "partial column must not read adjacent save slots"
                );
                assert_eq!(leb(&op, &mut p, false), 1200);
                assert_eq!(p, op.len());
                let mut invalid = first;
                invalid.rows[0].0 = 31;
                assert!(gen_debug_frame(target, &[("bad".into(), 30, invalid)]).is_err());
            }
        }
    }
}
