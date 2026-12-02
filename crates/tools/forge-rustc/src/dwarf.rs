//! DWARF v5 生成（C1 line-tables-only + C2 full 变量级）。
//!
//! **版本必须是 v5**：w64devkit gdb 16.2 对 PE 只支持 DWARF5——gcc 同源
//! 代码 -gdwarf-4 编译后 gdb 同样全失效（对照实证），默认 v5 正常。
//!
//! 段：
//! - `.debug_line`：行号程序（v5 头：version u16/address_size/
//!   segment_selector/opcode_base=13 + standard_opcode_lengths；目录表
//!   format_count=0+count=0；文件表 [DW_LNCT_path→DW_FORM_line_strp]，
//!   零基文件号由 CU 文件表统一分配，行程序和声明 DIE 共用；
//!   line_strp 偏移 4 字节。每函数**一个 sequence**（gcc/clang 布局——
//!   每行一个 sequence 会让行零跨度，gdb 丢弃零长度行）；函数级 +
//!   per-statement 行（B1，逐行 set_address reloc + advance_line 累加；
//!   末行 copy 后 advance_pc 到函数真实末地址——终端行不再零跨度）
//! - `.debug_line_str`：去重的路径字符串池（经四字节段偏移引用）
//! - `.debug_info`：单 CU（v5 头：unit_type/address_size；name=源文件
//!   路径、low_pc/high_pc/stmt_list） + 每函数 `DW_TAG_subprogram`
//!   （name/low_pc/high_pc=函数代码字节/decl_line；C2：frame_base +
//!   变量/参数 DIE + base_type/pointer_type）
//! - `.debug_aranges`：单 CU 地址范围（gdb 16 cooked index 的 pc→CU 映射）
//! - `.debug_abbrev`：缩写表（字符串属性用 DW_FORM_string 内联，无 strp）
//!
//! 帧展开由通用对象事务直接消费编译产物的CFI；本模块仅负责源码及变量描述。
//! CFI不依赖变量调试开关，也不在前端重复收集函数名、代码尺寸或帧事件。
//!
//! 地址属性（low_pc/set_address/aranges）和段偏移通过 DebugRelocation 传输，
//! 字段保持零，addend 只在引用记录中保存。函数地址用目标指针宽度，
//! abbrev/line/line_str/info/CIE 段偏移用 DWARF32 的 4 字节，类型 ref4 则相对 CU。
//! 结构错误历史（WA-31）：version u16、DIE 值流误写属性名、行程序
//! 头不合法（opcode_base/advance_line 漏发/set_file 0）、文件条目缺字段、
//! CU 范围/aranges/stmt_list 缺失、subprogram 缺 high_pc（gdb 建不了
//! function block → 变量 DIE 全丢）、每行一 sequence（零跨度）。

use code_forge::forge_object::{DebugRelocation, DebugSection};
pub(crate) mod collection;
mod die;
mod info;
pub(crate) mod instances;
mod materialized;
mod object_layout;
mod ranges;
mod recipe;
pub(crate) mod runtime_layout;
pub(crate) mod scopes;
mod signatures;
mod sources;
mod target;
mod type_writer;
pub(crate) mod types;
pub(crate) mod values;
use code_forge::ir::SourceLocation;
use sources::SourceFiles;
type FnLines = (String, SourceLocation, Vec<(u32, SourceLocation)>);
#[cfg(test)]
mod target_tests;
#[cfg(test)]
mod test_decode;
#[cfg(test)]
use target::TEST_TARGET;
pub(crate) use target::{DwarfAddressSpaces, DwarfTarget};

/// DWARF 行号程序操作码（DWARF v5）。
const DW_LNS_COPY: u8 = 0x01;
const DW_LNS_ADVANCE_PC: u8 = 0x02;
const DW_LNS_ADVANCE_LINE: u8 = 0x03;
const DW_LNS_SET_FILE: u8 = 0x04;
const DW_LNE_END_SEQUENCE: u8 = 0x01;
const DW_LNE_SET_ADDRESS: u8 = 0x02;

/// 生成单 CU、多源文件的 DWARF5 行程序。
/// 每函数一个 sequence；每条记录设置目标地址、零基文件号、列，再累加行差。
/// 地址字段保持零，函数内偏移只进入重定位记录。文件路径通过 DWARF32 的
/// line_strp 引用，文件号/列用 ULEB128，与目标地址位宽独立。
/// 末条记录推进到真实函数末尾再 end_sequence，避免零长度行区间。
fn gen_debug_line(
    target: DwarfTarget,
    fns: &[FnLines],
    fn_sizes: &std::collections::HashMap<String, u64>,
    files: &SourceFiles,
) -> (Vec<u8>, Vec<DebugRelocation>) {
    let mut buf: Vec<u8> = Vec::new();
    let unit_len_pos = 0usize;
    buf.extend_from_slice(&target.u32(0)); // unit_length 占位
    buf.extend_from_slice(&target.u16(5)); // DWARF version
    buf.push(target.address_size); // address_size
    buf.push(0); // segment_selector_size
    let hl_pos = buf.len();
    buf.extend_from_slice(&target.u32(0)); // header_length 占位
    buf.push(1); // minimum_instruction_length
    buf.push(1); // maximum_operations_per_instruction
    buf.push(1); // default_is_stmt
    buf.push(0xfb); // line_base = -5（有符号字节读）
    buf.push(14); // line_range
    buf.push(13); // opcode_base——standard opcodes 1..12
    // standard_opcode_lengths（opcode 1..12）：
    // copy0 advance_pc1 advance_line1 set_file1 set_column1 negate0
    // basic_block0 const_add_pc0 fixed_advance_pc1 prologue0 epilogue0 set_isa1
    buf.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
    // 目录表：format_count = 0 + dir_count = 0（v5 表 count 前缀——只写
    // format_count=0 会让读者把下一字段当目录 count 读：dir_count=0 空表
    // 才自洽；objdump "format count is zero but table is not empty"）
    buf.push(0);
    buf.push(0);
    // DWARF5 文件表零基索引，行程序显式 set_file；不再复制条目来猜读者基数。
    buf.push(1); // format_count
    buf.push(1); // DW_LNCT_path
    buf.push(0x1f); // DW_FORM_line_strp
    encode_uleb128(&mut buf, files.offsets.len() as u64);
    let mut relocs = Vec::new();
    for &offset in &files.offsets {
        relocs.push(DebugRelocation::section_offset(
            buf.len(),
            4,
            ".debug_line_str",
            i64::from(offset),
        ));
        buf.extend_from_slice(&target.u32(0));
    }
    let header_end = buf.len();
    let hl = header_end - (hl_pos + 4);
    buf[hl_pos..hl_pos + 4].copy_from_slice(&target.u32(hl as u32));

    for (sym, line, stmts) in fns {
        // 每函数一个 sequence（gcc/clang 布局——**每行一个 sequence 会让
        // 每行零跨度，gdb 丢弃零长度行 → 行号全空**）：函数起点行 + 每
        // 语句行（set_address 逐行 reloc），最后 end_sequence。
        // 行寄存器 sequence 起点 = 1：首行 delta = L - 1；同 sequence 内
        // 后续行 delta = L - 上一行（寄存器持续累加，不复位）。
        let mut prev_line = 1i64;
        for (addr, location) in std::iter::once((0i64, line))
            .chain(stmts.iter().map(|(off, loc)| (i64::from(*off), loc)))
        {
            let ln = i64::from(location.line.unwrap_or(0));
            push_line_row(
                target,
                &mut buf,
                &mut relocs,
                sym,
                addr,
                ln - prev_line,
                files.id(location),
                location.column.unwrap_or(0),
            );
            prev_line = ln;
        }
        // 终端行修复（M2）：末行 copy 后直接 end_sequence → 末行零跨度
        // [X, X)，gdb 丢弃零长度行 → 最后一行行号丢失（line 0）。对照
        // gcc：末行延伸到函数真实末地址 = fn 起点 + fn_sizes。发一条
        // advance_pc 把地址寄存器推到 fn_end（delta=0/大小未知则省略）。
        let fn_end = fn_sizes.get(sym).copied().unwrap_or(0);
        let last_addr = stmts.last().map(|(o, _)| *o as u64).unwrap_or(0);
        if fn_end > last_addr {
            buf.push(DW_LNS_ADVANCE_PC);
            encode_uleb128(&mut buf, fn_end - last_addr);
        }
        // end_sequence（sequence 终止；行寄存器复位 1）
        buf.push(0); // extended
        buf.push(1);
        buf.push(DW_LNE_END_SEQUENCE);
    }
    let unit_len = buf.len() - (unit_len_pos + 4);
    buf[unit_len_pos..unit_len_pos + 4].copy_from_slice(&target.u32(unit_len as u32));
    (buf, relocs)
}

/// 追加一行（同 sequence 内）：set_address(addr 占位 + reloc) + set_file + set_column
/// + advance_line(delta) + copy。delta 由调用方按行寄存器当前值计算。
#[allow(clippy::too_many_arguments)]
fn push_line_row(
    target: DwarfTarget,
    buf: &mut Vec<u8>,
    relocs: &mut Vec<DebugRelocation>,
    sym: &str,
    addr: i64,
    delta: i64,
    file: u64,
    column: u32,
) {
    buf.push(0); // extended
    buf.push(1 + target.address_size); // operand length
    buf.push(DW_LNE_SET_ADDRESS);
    let addr_pos = buf.len();
    // 字段保持零；函数内偏移由显式记录交给目标对象格式编码。
    target.address(buf, 0);
    relocs.push(DebugRelocation::address(
        addr_pos,
        target.address_size,
        sym,
        addr,
    ));
    buf.push(DW_LNS_SET_FILE);
    encode_uleb128(buf, file);
    buf.push(5); // DW_LNS_set_column
    encode_uleb128(buf, u64::from(column));
    buf.push(DW_LNS_ADVANCE_LINE);
    encode_sleb128(buf, delta);
    buf.push(DW_LNS_COPY);
}

/// 生成 `.debug_aranges`：单 CU 一个地址范围（low_pc 占位 + reloc 到首
/// 函数符号，length = code_span）。gdb 16（cooked index）的 pc→CU 映射
/// 依赖 aranges——缺则命中 CU 外的 pc 时帧落回 COFF 符号（"__end__"）、
/// info args/locals 全空（实测，w64devkit gdb 16.2）。
/// 返回 (字节, relocs)。
pub fn gen_debug_aranges(
    target: DwarfTarget,
    first_sym: Option<&str>,
    code_span: u64,
) -> (Vec<u8>, Vec<DebugRelocation>) {
    let mut buf: Vec<u8> = Vec::new();
    buf.extend_from_slice(&target.u32(0)); // unit_length 占位
    buf.extend_from_slice(&target.u16(2)); // version = 2
    let mut relocs = vec![DebugRelocation::section_offset(
        buf.len(),
        4,
        ".debug_info",
        0,
    )];
    buf.extend_from_slice(&target.u32(0)); // 对应 CU 的段偏移
    buf.push(target.address_size); // address_size
    buf.push(0); // segment_size
    while !buf
        .len()
        .is_multiple_of(usize::from(target.address_size) * 2)
    {
        buf.push(0); // 头补齐到 tuple 对齐（2×addr_size）
    }
    let apos = buf.len();
    target.address(&mut buf, 0); // address 占位 → 首函数
    if let Some(sym) = first_sym {
        relocs.push(DebugRelocation::address(apos, target.address_size, sym, 0));
    }
    target.address(&mut buf, code_span); // length
    target.address(&mut buf, 0); // (0,0) 终止 tuple
    target.address(&mut buf, 0);
    let ul = buf.len() - 4;
    buf[..4].copy_from_slice(&target.u32(ul as u32));
    (buf, relocs)
}

/// 生成源码及变量 DWARF 段；帧展开由对象层统一生成。
/// `src_file`：源文件路径（CU 名 + .debug_line file 条目——gdb `list`/
/// 源码断点需要真实文件名，crate 名匹配不到磁盘文件）。
/// `code_span`：从首个调试函数到实际代码段末尾的跨度，包含对象内的对齐填充。
/// 由对象写入器提供，不能用固定余量猜测；窄位宽溢出在写入前拒绝。
/// `fn_sizes`：符号 → 函数代码字节（subprogram high_pc；行程序终端行
/// advance 目标）。
/// 返回独立调试段及显式引用列表，交对象写入器整批声明后解析。
#[allow(clippy::too_many_arguments)]
pub(crate) struct DebugUnitInput<'a> {
    pub target: DwarfTarget,
    pub spaces: &'a DwarfAddressSpaces,
    pub lines: &'a [FnLines],
    pub functions: &'a [instances::FunctionDebug],
    /// 最终编译产物的按函数帧基址投影；缺项表示不可用，不能回退到目标默认寄存器。
    /// 这里只借用寄存器列目录，不拥有或复制对象层消费的完整 CFI。
    pub frame_registers: &'a std::collections::HashMap<&'a str, u32>,
    pub producer: &'a str,
    pub source: &'a str,
    pub code_span: u64,
    pub function_sizes: &'a std::collections::HashMap<String, u64>,
    pub full: bool,
}

/// Build a complete unit from final machine extents and owned source views.
/// Each section keeps its own address/section-offset relocation contract.
pub(crate) fn build_dwarf_sections(input: DebugUnitInput<'_>) -> Result<Vec<DebugSection>, String> {
    let target = input.target;
    let bits = u32::from(target.address_size) * 8;
    if bits == 0 || bits > 64 {
        return Err("DWARF address width exceeds the value carrier".into());
    }
    let max = u64::MAX >> (64 - bits);
    if input.code_span > max
        || input.function_sizes.values().any(|size| *size > max)
        || input
            .lines
            .iter()
            .any(|(_, _, rows)| rows.iter().any(|(off, _)| u64::from(*off) > max))
    {
        return Err("DWARF code range exceeds target address width".into());
    }
    for (symbol, _, rows) in input.lines {
        let size = input
            .function_sizes
            .get(symbol)
            .ok_or("debug function has no final code extent")?;
        if rows.iter().any(|(offset, _)| u64::from(*offset) > *size) {
            return Err("debug line row lies outside its final function extent".into());
        }
    }
    let declarations: Vec<_> = input
        .functions
        .iter()
        .flat_map(|function| {
            let scopes = function.scopes();
            function
                .sources()
                .iter()
                .map(|source| info::declaration_location(&source.declaration))
                .chain(
                    scopes
                        .functions()
                        .iter()
                        .map(|function| info::declaration_location(&function.declaration)),
                )
                .chain(
                    scopes
                        .scopes()
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| *index != scopes.root())
                        .map(|(_, scope)| info::declaration_location(&scope.declaration)),
                )
                .chain(
                    scopes
                        .scopes()
                        .iter()
                        .filter_map(|scope| scope.inlined.as_ref())
                        .map(|call| info::declaration_location(&call.callsite)),
                )
        })
        .collect();
    let files = SourceFiles::new(
        input.source,
        input
            .lines
            .iter()
            .flat_map(|(_, declaration, rows)| {
                std::iter::once(declaration).chain(rows.iter().map(|(_, location)| location))
            })
            .chain(declarations.iter()),
    )?;
    let (line, line_relocations) =
        gen_debug_line(target, input.lines, input.function_sizes, &files);
    let encoded = info::encode(&input, &files)?;
    let first_symbol = input.lines.first().map(|(symbol, _, _)| symbol.as_str());
    let (aranges, arange_relocations) = gen_debug_aranges(target, first_symbol, input.code_span);
    Ok(vec![
        (".debug_line", line, line_relocations),
        (".debug_line_str", files.strings, Vec::new()),
        (".debug_info", encoded.unit.info, encoded.unit.relocations),
        (".debug_aranges", aranges, arange_relocations),
        (".debug_abbrev", encoded.unit.abbrev, Vec::new()),
        (".debug_rnglists", encoded.ranges, encoded.range_relocations),
    ]
    .into_iter()
    .map(|(name, data, relocations)| DebugSection {
        name: name.into(),
        data,
        relocations,
    })
    .collect())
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

/// 编码 ULEB128（行号程序及属性操作数）。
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

    fn decode_sleb(bytes: &[u8]) -> i64 {
        let mut at = 0;
        super::test_decode::leb(bytes, &mut at, true) as i64
    }
    fn line_fixture(
        target: DwarfTarget,
        fns: &[(String, u32, Vec<(u32, u32)>)],
        sizes: &std::collections::HashMap<String, u64>,
    ) -> (Vec<u8>, Vec<DebugRelocation>) {
        let fns: Vec<FnLines> = fns
            .iter()
            .map(|(sym, line, rows)| {
                (
                    sym.clone(),
                    SourceLocation::new("test", *line, 0),
                    rows.iter()
                        .map(|(off, line)| (*off, SourceLocation::new("test", *line, 0)))
                        .collect(),
                )
            })
            .collect();
        super::gen_debug_line(
            target,
            &fns,
            sizes,
            &SourceFiles::new("test", std::iter::empty()).unwrap(),
        )
    }

    fn resolve_addresses(
        mut data: Vec<u8>,
        relocs: Vec<DebugRelocation>,
    ) -> (Vec<u8>, Vec<(usize, String)>) {
        let mut addresses = Vec::new();
        for reloc in relocs {
            if let code_forge::forge_object::DebugTarget::Symbol(name) = reloc.target {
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
    fn line_program_basic() {
        let fns = vec![
            ("main".to_string(), 10u32, vec![]),
            (
                "helper".to_string(),
                20u32,
                vec![(4u32, 21u32), (12u32, 22u32)],
            ),
        ];
        // fn_sizes（终端行 advance 目标）：main 30B / helper 40B
        let mut sizes = std::collections::HashMap::new();
        sizes.insert("main".to_string(), 30u64);
        sizes.insert("helper".to_string(), 40u64);
        let (bytes, relocs) = line_fixture(TEST_TARGET, &fns, &sizes);
        let (bytes, relocs) = resolve_addresses(bytes, relocs);
        assert!(bytes.len() > 24, "line program too small");
        // 函数级 2 + helper 的 2 个 per-statement = 4 个 reloc
        assert_eq!(relocs.len(), 4, "reloc per line entry");
        assert_eq!(relocs[0].1, "main");
        // .debug_line_str 串池：gen_debug_line_str 携带源路径
        let strs = SourceFiles::new("test_crate", std::iter::empty())
            .unwrap()
            .strings;
        assert!(
            strs.windows(10).any(|w| w == b"test_crate"),
            "line_str 池含路径"
        );
        // unit_length 非 0
        let unit_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        assert_eq!(unit_len as usize, bytes.len() - 4);
    }

    #[test]
    fn per_statement_offsets_resolve_from_explicit_addends() {
        // 模拟链接器应用地址引用的 addend，再独立解析行号程序。编码器原始字段
        // 必须为零，不能把 COFF 隐式 addend 的对象层规则混入 DWARF 生成器。
        let fns = vec![("helper".to_string(), 20u32, vec![(12u32, 22u32)])];
        let mut sizes = std::collections::HashMap::new();
        sizes.insert("helper".to_string(), 40u64);
        let (bytes, relocs) = line_fixture(TEST_TARGET, &fns, &sizes);
        let (bytes, relocs) = resolve_addresses(bytes, relocs);
        assert_eq!(relocs.len(), 2);
        // 本测试目标为 x86_64；第 2 个地址字段解析为函数内偏移 12。
        let off = relocs[1].0;
        let v = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
        assert_eq!(v, 12, "resolved per-statement set_address = instr offset");
    }

    #[test]
    fn line_program_structurally_decodes() {
        // 独立解码 DWARF5 头及行状态机：文件号零基、列明确设置、
        // 同一函数内累加行差，end_sequence 才复位。
        let fns = vec![
            (
                "main".to_string(),
                10u32,
                vec![(4u32, 11u32), (12u32, 12u32)],
            ),
            ("helper".to_string(), 20u32, vec![]),
        ];
        // fn_sizes：终端行 advance 目标（main 末行 @12 → 推进 8 到 20；
        // helper 仅 decl 行 @0 → 推进 24 到 24）
        let mut sizes = std::collections::HashMap::new();
        sizes.insert("main".to_string(), 20u64);
        sizes.insert("helper".to_string(), 24u64);
        let (bytes, relocs) = line_fixture(TEST_TARGET, &fns, &sizes);
        let (bytes, relocs) = resolve_addresses(bytes, relocs);
        // 头部 reloc 数 = 4 条目（main + 2 stmt + helper）
        assert_eq!(relocs.len(), 4);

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
        let unit_len = rd_u32(&mut p);
        assert_eq!(
            unit_len as usize,
            bytes.len() - 4,
            "unit_length covers section"
        );
        // v5：version u16 / address_size / segment_selector_size / header_length
        assert_eq!(bytes[p], 5, "line version lo");
        assert_eq!(bytes[p + 1], 0, "line version hi");
        p += 2;
        assert_eq!(bytes[p], 8, "address_size");
        p += 1;
        assert_eq!(bytes[p], 0, "segment_selector_size");
        p += 1;
        let hl = rd_u32(&mut p);
        let header_end = p + hl as usize;
        assert_eq!(bytes[p], 1, "min_inst_length");
        p += 1;
        assert_eq!(bytes[p], 1, "max_ops_per_inst");
        p += 1;
        assert_eq!(bytes[p], 1, "default_is_stmt");
        p += 1;
        assert_eq!(bytes[p] as i8, -5, "line_base = -5");
        p += 1;
        assert_eq!(bytes[p], 14, "line_range");
        p += 1;
        let opcode_base = bytes[p];
        p += 1;
        assert_eq!(opcode_base, 13, "opcode_base covers std opcodes 1..12");
        p += (opcode_base - 1) as usize; // standard_opcode_lengths
        // v5：目录表 format_count = 0 + dir_count = 0（空表）
        assert_eq!(bytes[p], 0, "dir format count 0");
        p += 1;
        assert_eq!(bytes[p], 0, "dir count 0");
        p += 1;
        // 文件表：format_count = 1，[DW_LNCT_path → DW_FORM_line_strp]，
        // count = 1，entry = line_strp 偏移 0
        assert_eq!(bytes[p], 1, "file format count 1");
        p += 1;
        assert_eq!(bytes[p], 1, "DW_LNCT_path");
        p += 1;
        assert_eq!(bytes[p], 0x1f, "DW_FORM_line_strp");
        p += 1;
        assert_eq!(rd_uleb(&mut p), 1, "DWARF5 文件表只保存一个真实条目");
        // line_strp 偏移 4 字节
        assert_eq!(&bytes[p..p + 4], &[0, 0, 0, 0], "file[0] strp 偏移 0");
        p += 4;
        assert_eq!(p, header_end, "header ends exactly at header_length");

        // 行程序：每函数一个 sequence（decl 行 + stmt 行 + 终端 advance +
        // end_sequence）——行寄存器 sequence 起点 = 1，同 sequence 内累加
        //（delta 相对上一行）。终端行（M2）：末行 copy 后 advance_pc 到
        // fn_sizes（末行不再零跨度——否则 gdb 丢零长度行，行号丢失）。
        let mut ops: Vec<i64> = Vec::new(); // 每行 advance_line 操作数
        let mut addrs_found: Vec<u64> = Vec::new();
        let mut want_rows: Vec<(u32, i64)> = Vec::new(); // (addr, 目标行)
        for (_sym, line, stmts) in &fns {
            let mut fn_rows: Vec<(u32, i64)> = vec![(0, *line as i64)];
            for (off, ln) in stmts {
                fn_rows.push((*off, *ln as i64));
            }
            want_rows.extend(fn_rows.iter().copied());
            // 该函数序列的行记录
            for _ in 0..fn_rows.len() {
                // 行记录（set_address + set_file + advance_line + copy）
                assert_eq!(bytes[p], 0, "extended opcode");
                p += 1;
                assert_eq!(bytes[p], 9, "set_address operand len");
                p += 1;
                assert_eq!(bytes[p], 2, "DW_LNE_set_address");
                p += 1;
                addrs_found.push(u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap()));
                p += 8;
                assert_eq!(bytes[p], 4, "DW_LNS_set_file");
                p += 1;
                assert_eq!(bytes[p], 0, "DWARF5 主文件 index 0");
                p += 1;
                assert_eq!(bytes[p], 5, "DW_LNS_set_column");
                p += 1;
                assert_eq!(rd_uleb(&mut p), 0);
                assert_eq!(bytes[p], 3, "DW_LNS_advance_line");
                p += 1;
                let s0 = p;
                while bytes[p] & 0x80 != 0 {
                    p += 1;
                }
                p += 1; // sleb 末字节
                ops.push(decode_sleb(&bytes[s0..p]));
                assert_eq!(bytes[p], 1, "DW_LNS_copy");
                p += 1;
            }
            // 终端行 advance_pc：末行 copy 后推进到 fn_sizes[sym]
            let want_advance =
                sizes.get(_sym.as_str()).copied().unwrap_or(0) - fn_rows.last().unwrap().0 as u64;
            if want_advance > 0 {
                assert_eq!(bytes[p], 2, "DW_LNS_advance_pc");
                p += 1;
                assert_eq!(
                    rd_uleb(&mut p),
                    want_advance,
                    "terminal advance to fn end ({_sym})"
                );
            }
            // end_sequence
            assert_eq!(bytes[p], 0, "extended");
            p += 1;
            assert_eq!(bytes[p], 1, "end_sequence len");
            p += 1;
            assert_eq!(bytes[p], 1, "DW_LNE_end_sequence");
            p += 1;
        }
        assert_eq!(p, bytes.len(), "program consumed to exact end");
        // 解码行：行寄存器在 end_sequence 后复位为 1（每函数序列起点 1）——
        // 按函数分组累加 delta 得目标行。
        let mut want_lines: Vec<i64> = Vec::new();
        let mut got_lines: Vec<i64> = Vec::new();
        let mut reg = 1i64;
        let mut op_i = 0usize;
        for (_sym, line, stmts) in &fns {
            want_lines.push(*line as i64);
            reg += ops[op_i];
            got_lines.push(reg);
            op_i += 1;
            for (_, ln) in stmts {
                want_lines.push(*ln as i64);
                reg += ops[op_i];
                got_lines.push(reg);
                op_i += 1;
            }
            reg = 1; // end_sequence 复位
        }
        assert_eq!(got_lines, want_lines, "每 sequence 行 = 目标行");
        let want_addrs: Vec<u64> = want_rows.iter().map(|(a, _)| *a as u64).collect();
        assert_eq!(addrs_found, want_addrs, "应用 addend 后地址 = 指令偏移");
    }

    #[test]
    fn aranges_structurally_parses() {
        // 单 CU 范围：(header, pad 到 16, addr 占位 + reloc, length,
        // (0,0) 终止 tuple)。gdb 16 cooked index 依赖它做 pc→CU 映射。
        let (bytes, relocs) = gen_debug_aranges(TEST_TARGET, Some("f"), 0x30);
        let (bytes, relocs) = resolve_addresses(bytes, relocs);
        assert_eq!(relocs.len(), 1);
        assert_eq!(relocs[0].1, "f");
        // 头部：unit_length / version 2 / debug_info_offset 0 / addr 8 / seg 0
        let ul = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(ul, bytes.len() - 4, "unit_length covers section");
        assert_eq!(&bytes[4..6], &[2, 0], "aranges version 2");
        assert_eq!(&bytes[6..10], &[0, 0, 0, 0], "debug_info_offset 0");
        assert_eq!(bytes[10], 8, "address_size");
        assert_eq!(bytes[11], 0, "segment_size");
        // tuple 起点必须 16 对齐（2×address_size）
        let tup = ((4 + 2 + 4 + 1 + 1) + 3) & !3;
        let _ = tup;
        let mut p = 12usize;
        while !p.is_multiple_of(16) {
            assert_eq!(bytes[p], 0, "pad byte");
            p += 1;
        }
        assert_eq!(p, relocs[0].0, "addr 占位位置");
        let addr = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
        assert_eq!(addr, 0, "addr 占位 0（reloc 补）");
        p += 8;
        let len = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
        assert_eq!(len, 0x30, "length = code_span");
        p += 8;
        // 终止 tuple (0,0)
        assert_eq!(&bytes[p..p + 8], &[0u8; 8], "terminator addr 0");
        p += 8;
        assert_eq!(&bytes[p..p + 8], &[0u8; 8], "terminator len 0");
        assert_eq!(p + 8, bytes.len(), "exact end");
    }

    #[test]
    fn line_end_advance_to_fn_end() {
        // 终端行（M2）：末行 copy 后、end_sequence 前必须 advance_pc 到
        // fn_sizes（末行不再零跨度——gdb 丢零长度行 → 最后一行行号丢失）。
        // 1) 单函数 decl@0 + stmt@4，size=20 → 末行(4)推进 16 → 20
        let fns = vec![("f".to_string(), 10u32, vec![(4u32, 11u32)])];
        let mut sizes = std::collections::HashMap::new();
        sizes.insert("f".to_string(), 20u64);
        let (bytes, _) = line_fixture(TEST_TARGET, &fns, &sizes);
        // 程序尾：advance_pc(2) uleb16(0x10) + end_sequence(0 1 1)
        assert_eq!(
            &bytes[bytes.len() - 5..],
            &[DW_LNS_ADVANCE_PC, 0x10, 0, 1, DW_LNE_END_SEQUENCE],
            "decl+1 stmt 的序列以 advance_pc 16 收尾"
        );
        // 2) 无 per-statement（仅 decl@0），size=20 → 推进 20（decl 行覆盖全函数）
        let fns = vec![("f".to_string(), 10u32, vec![])];
        let (bytes, _) = line_fixture(TEST_TARGET, &fns, &sizes);
        assert_eq!(
            &bytes[bytes.len() - 5..],
            &[DW_LNS_ADVANCE_PC, 0x14, 0, 1, DW_LNE_END_SEQUENCE],
            "decl-only 序列以 advance_pc 20 收尾（decl 行覆盖全函数）"
        );
        // 3) fn_sizes 缺失（未知大小）→ 无 advance（保持旧行为，安全）
        let fns = vec![("g".to_string(), 10u32, vec![(4u32, 11u32)])];
        let (bytes, _) = line_fixture(TEST_TARGET, &fns, &Default::default());
        assert_eq!(
            &bytes[bytes.len() - 3..],
            &[0, 1, DW_LNE_END_SEQUENCE],
            "大小未知：直接 end_sequence（无 advance）"
        );
        // 4) advance_pc 不发 reloc（行表 reloc 数 = 行数，不含终端 advance）
        let (bytes, relocs) = line_fixture(TEST_TARGET, &fns, &Default::default());
        let (_, relocs) = resolve_addresses(bytes, relocs);
        let fns = vec![("f".to_string(), 10u32, vec![(4u32, 11u32), (12u32, 12u32)])];
        let (bytes, relocs2) = line_fixture(TEST_TARGET, &fns, &sizes);
        let (_, relocs2) = resolve_addresses(bytes, relocs2);
        assert_eq!(relocs.len(), 2, "decl + stmt（无 reloc 变化）");
        assert_eq!(relocs2.len(), 3, "advance_pc 不产 reloc");
    }
}
