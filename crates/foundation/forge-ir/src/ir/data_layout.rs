//! Data layout — target-specific type sizing and alignment.
//!
//! Replaces the hardcoded 8-byte pointer size and 64-bit assumptions
//! with a configurable data layout model inspired by LLVM's DataLayout.
//!
//! # LLVM DataLayout string format (subset supported)
//!
//! ```text
//! e-m:e-p:64:64-i64:64-f80:128-n8:16:32:64-S128
//! ```
//!
//! - `e` / `E`: little / big endian
//! - `m:<mangling>`: name mangling (e=ELF, w=Windows COFF, o=Mach-O)
//! - `p:<size>:<abi>:<pref>`: pointer size/alignment for addr space
//! - `i<size>:<abi>:<pref>`: integer alignment by bit width
//! - `f<size>:<abi>:<pref>`: float alignment by bit width
//! - `v<size>:<abi>:<pref>`: vector alignment by bit width
//! - `a:<abi>:<pref>`: aggregate alignment
//! - `n<size>:<size>:...`: native integer widths
//! - `S<size>`: stack alignment
//! - `Fi<abi>` / `Fn<abi>`: function address alignment (validated, not a type layout)
use crate::error::IrError;

use crate::entity::Endianness;
use crate::util::imm_str::ImmStr;
use std::collections::HashMap;

// ============================================================
// DataLayout
// ============================================================

/// Target data layout — controls type sizes, alignments, and pointer width.
///
/// Stored in `Module` (shared across functions) and referenced by `TypeStore`
/// for size/alignment queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataLayout {
    /// Target endianness.
    pub endianness: Endianness,

    /// Name mangling scheme.
    pub mangling: Mangling,

    /// Pointer size and alignment per address space.
    /// Key: address space (0 = default/generic).
    /// Value: (size in bytes, ABI alignment in bytes).
    pub pointer_layout: HashMap<u32, (u32, u32)>,

    /// Integer alignment overrides by bit width.
    pub integer_alignments: HashMap<u32, u32>,

    /// Float alignment overrides by bit width.
    pub float_alignments: HashMap<u16, u32>,

    /// Vector alignment overrides by total bit width.
    pub vector_alignments: HashMap<u32, u32>,

    /// Minimum alignment for unpacked aggregates; 0 means no extra requirement.
    pub aggregate_align: u32,

    /// Native integer widths (in bits), sorted.
    pub native_integer_widths: Vec<u32>,

    /// Stack alignment in bytes; 0 means unspecified, not a type-alignment cap.
    pub stack_align: u32,
}

/// LLVM DataLayout 字符串格式（与 [`DataLayout::parse`] 对称）。
///
/// 内存中的对齐单位为字节，LLVM 文本为位；不从对齐表推导向量计算能力。
impl std::fmt::Display for DataLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = Vec::new();
        match self.endianness {
            Endianness::Little => parts.push("e".to_string()),
            Endianness::Big => parts.push("E".to_string()),
        }
        parts.push(
            match self.mangling {
                Mangling::Elf => "m:e",
                Mangling::MachO => "m:o",
                Mangling::WindowsCoff => "m:w",
            }
            .to_string(),
        );
        // pointer layout（按地址空间排序保证确定性）
        let mut ptrs: Vec<_> = self.pointer_layout.iter().collect();
        ptrs.sort_by_key(|(as_, _)| **as_);
        for (as_, &(size_bytes, abi_bytes)) in ptrs {
            parts.push(if *as_ == 0 {
                format!(
                    "p:{}:{}",
                    u64::from(size_bytes) * 8,
                    u64::from(abi_bytes) * 8
                )
            } else {
                format!(
                    "p{}:{}:{}",
                    as_,
                    u64::from(size_bytes) * 8,
                    u64::from(abi_bytes) * 8
                )
            });
        }
        // 整数/浮点/向量对齐：`i{bits}:{abi_bits}`（abi 字节 → bit）
        let mut ints: Vec<_> = self.integer_alignments.iter().collect();
        ints.sort_by_key(|(b, _)| **b);
        for (bits, align) in ints {
            parts.push(format!("i{}:{}", bits, u64::from(*align) * 8));
        }
        let mut floats: Vec<_> = self.float_alignments.iter().collect();
        floats.sort_by_key(|(b, _)| **b);
        for (bits, align) in floats {
            parts.push(format!("f{}:{}", bits, u64::from(*align) * 8));
        }
        let mut vecs: Vec<_> = self.vector_alignments.iter().collect();
        vecs.sort_by_key(|(b, _)| **b);
        for (bits, align) in vecs {
            parts.push(format!("v{}:{}", bits, u64::from(*align) * 8));
        }
        if self.aggregate_align != 0 {
            parts.push(format!("a:{}", u64::from(self.aggregate_align) * 8));
        }
        if !self.native_integer_widths.is_empty() {
            let mut w = self.native_integer_widths.clone();
            w.sort();
            parts.push(format!(
                "n{}",
                w.iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(":")
            ));
        }
        if self.stack_align != 0 {
            parts.push(format!("S{}", u64::from(self.stack_align) * 8));
        }
        write!(f, "{}", parts.join("-"))
    }
}

impl DataLayout {
    /// Validate numeric facts at ingestion boundaries. Alignment is in bytes;
    /// pointer bits must fit the IR's u32 width contract. This does not assert
    /// that an executable backend exists for the described target.
    pub fn validate(&self) -> Result<(), IrError> {
        let invalid = |detail: String| IrError::Semantic(format!("invalid data layout: {detail}"));
        for (&space, &(size, align)) in &self.pointer_layout {
            if size == 0 || size.checked_mul(8).is_none() || !align.is_power_of_two() {
                return Err(invalid(format!(
                    "pointer address space {space}: size={size}, align={align}"
                )));
            }
        }
        for (kind, bits, align) in self
            .integer_alignments
            .iter()
            .map(|(&b, &a)| ("integer", b, a))
            .chain(
                self.float_alignments
                    .iter()
                    .map(|(&b, &a)| ("float", u32::from(b), a)),
            )
            .chain(
                self.vector_alignments
                    .iter()
                    .map(|(&b, &a)| ("vector", b, a)),
            )
        {
            if bits == 0 || !align.is_power_of_two() {
                return Err(invalid(format!("{kind} width={bits}, align={align}")));
            }
        }
        for (name, align) in [
            ("aggregate", self.aggregate_align),
            ("stack", self.stack_align),
        ] {
            if align != 0 && !align.is_power_of_two() {
                return Err(invalid(format!("{name} align={align}")));
            }
        }
        if self.native_integer_widths.contains(&0)
            || self.native_integer_widths.windows(2).any(|w| w[0] >= w[1])
        {
            return Err(invalid(
                "native integer widths must be nonzero, sorted and unique".into(),
            ));
        }
        Ok(())
    }
    /// 是否全默认（未配置任何字段——display 省略 datalayout 行）。
    pub fn is_default(&self) -> bool {
        self.endianness == Endianness::Little
            && self.mangling == Mangling::Elf
            && self.pointer_layout.is_empty()
            && self.integer_alignments.is_empty()
            && self.float_alignments.is_empty()
            && self.vector_alignments.is_empty()
            && self.aggregate_align == 0
            && self.native_integer_widths.is_empty()
            && self.stack_align == 0
    }

    /// Create the default 64-bit little-endian data layout (x86-64 Linux).
    pub fn x86_64_linux() -> Self {
        Self {
            endianness: Endianness::Little,
            mangling: Mangling::Elf,
            pointer_layout: {
                let mut m = HashMap::new();
                m.insert(0, (8, 8)); // addr space 0: 8-byte ptr
                m
            },
            integer_alignments: {
                let mut m = HashMap::new();
                m.insert(1, 1); // i1 → 1
                m.insert(8, 1);
                m.insert(16, 2);
                m.insert(32, 4);
                m.insert(64, 8);
                m.insert(128, 16);
                m
            },
            float_alignments: {
                let mut m = HashMap::new();
                m.insert(16, 2); // f16 → 2
                m.insert(32, 4); // f32 → 4
                m.insert(64, 8); // f64 → 8
                m.insert(128, 16); // f128 → 16
                m
            },
            vector_alignments: {
                let mut m = HashMap::new();
                m.insert(64, 8);
                m.insert(128, 16);
                m.insert(256, 32);
                m.insert(512, 64);
                m
            },
            aggregate_align: 0, // 0 = use max field alignment
            native_integer_widths: vec![8, 16, 32, 64],
            stack_align: 16,
        }
    }

    /// i686 System V layout: scalar, pointer and stack alignment are independent.
    pub fn x86_32_linux() -> Self {
        let mut dl = Self::x86_64_linux();
        dl.pointer_layout.insert(0, (4, 4)); // 4-byte ptr
        dl.integer_alignments.insert(64, 4);
        dl.float_alignments.insert(64, 4);
        dl.float_alignments.insert(80, 4);
        dl.native_integer_widths = vec![8, 16, 32];
        dl.stack_align = 16;
        // Update vector alignments for 32-bit
        dl.vector_alignments.clear();
        dl.vector_alignments.insert(64, 8);
        dl.vector_alignments.insert(128, 16);
        dl.vector_alignments.insert(256, 16);
        dl
    }

    /// Parse the LLVM data-layout subset used by Forge.
    ///
    /// Supported specifiers: `e`/`E`, `m:`, `p:`, `i:`, `f:`, `v:`, `a:`,
    /// `n`, `S`, `Fi`/`Fn`. The `-` prefix separator and `:pref` alignment parts are
    /// accepted but the preferred alignment is currently ignored.
    /// 函数地址对齐只提供优化事实，不改变指针内存槽的大小或 ABI 对齐。
    /// 与 rustc 的类型布局投影一致，此模型校验 F 字段但不保存或使用该优化事实。
    ///
    /// Returns `Err(msg)` for unparseable or unsupported specifiers.
    pub fn parse(s: &str) -> Result<Self, IrError> {
        let mut dl = Self::x86_64_linux();
        dl.pointer_layout.clear();
        dl.integer_alignments.clear();
        dl.float_alignments.clear();
        dl.vector_alignments.clear();
        dl.native_integer_widths.clear();
        dl.stack_align = 0;

        for part in s.split('-') {
            if part.is_empty() {
                continue;
            }
            let mut chars = part.chars().peekable();
            let spec = chars.next().unwrap_or('\0');
            // Consume optional colon separator
            let rest: String = if chars.peek() == Some(&':') {
                chars.next();
                chars.collect()
            } else {
                chars.collect()
            };

            match spec {
                'e' if rest.is_empty() => dl.endianness = Endianness::Little,
                'E' if rest.is_empty() => dl.endianness = Endianness::Big,
                'm' => {
                    dl.mangling = match rest.as_str() {
                        "e" => Mangling::Elf,
                        "o" => Mangling::MachO,
                        "w" | "x" => Mangling::WindowsCoff,
                        _ => return Err(IrError::Parse(format!("unknown mangling: '{}'", rest))),
                    };
                }
                'p' => {
                    // Format: p[<AS>]:<size_in_bits>:<abi>[:<pref>]
                    // The part before the spec character is already consumed.
                    // We have the raw segment, e.g. "p:64:64" or "p1:32:32"
                    let seg = part; // the full segment like "p:64:64"
                    let after_p = &seg[1..]; // strip 'p', get ":64:64" or "1:32:32"
                    let (as_num, size_abi_str) = if let Some(str) = after_p.strip_prefix(':') {
                        // p:size:abi — no addr space
                        (0u32, str) // strip leading ':'
                    } else if let Some(colon_pos) = after_p.find(':') {
                        // p1:32:32 — AS number then size:abi
                        let as_str = &after_p[..colon_pos];
                        let as_num: u32 = as_str.parse().map_err(|_| {
                            IrError::Parse(format!("invalid pointer address space: '{as_str}'"))
                        })?;
                        (as_num, &after_p[colon_pos + 1..])
                    } else {
                        return Err(IrError::Parse(format!("invalid p spec: '{}'", seg)));
                    };
                    let (size_bits, abi) = parse_size_align(size_abi_str)
                        .ok_or(format!("invalid p spec: '{}'", seg))?;
                    // Convert from bits to bytes
                    if size_bits == 0 || !size_bits.is_multiple_of(8) {
                        return Err(IrError::Parse(format!(
                            "pointer width must be a nonzero whole number of bytes: '{seg}'"
                        )));
                    }
                    let size_bytes = size_bits / 8;
                    let abi_bytes = alignment_bytes(abi, false)?;
                    dl.pointer_layout.insert(as_num, (size_bytes, abi_bytes));
                }
                'i' => {
                    let (bits, abi) =
                        parse_size_align(&rest).ok_or(format!("invalid i spec: '{}'", part))?;
                    if bits == 0 {
                        return Err(IrError::Parse("zero integer layout width".into()));
                    }
                    // i spec: <size> is bit width (key), <abi> is in bits → convert to bytes
                    dl.integer_alignments
                        .insert(bits, alignment_bytes(abi, false)?);
                }
                'f' => {
                    let (bits, abi) =
                        parse_size_align(&rest).ok_or(format!("invalid f spec: '{}'", part))?;
                    let bits = u16::try_from(bits)
                        .map_err(|_| IrError::Parse("float layout width exceeds u16".into()))?;
                    if bits == 0 {
                        return Err(IrError::Parse("zero float layout width".into()));
                    }
                    dl.float_alignments
                        .insert(bits, alignment_bytes(abi, false)?);
                }
                'v' => {
                    let (bits, abi) =
                        parse_size_align(&rest).ok_or(format!("invalid v spec: '{}'", part))?;
                    if bits == 0 {
                        return Err(IrError::Parse("zero vector layout width".into()));
                    }
                    // v spec: <size> is total bit width, <abi> is in bits → convert
                    dl.vector_alignments
                        .insert(bits, alignment_bytes(abi, false)?);
                }
                'a' => {
                    // a spec: `<abi>[:<pref>]`——pref 可省略(默认 = abi)
                    //（第二十九轮:display 输出单值 `a:<abi>`,parser 原要求
                    // 双值;LLVM 语法单值合法,roundtrip 不等）
                    let values: Vec<_> = rest.split(':').collect();
                    if values.is_empty() || values.len() > 2 {
                        return Err(IrError::Parse(format!("invalid a spec: '{part}'")));
                    }
                    let abi = values[0]
                        .parse::<u64>()
                        .map_err(|_| IrError::Parse(format!("invalid a spec: '{part}'")))?;
                    if let Some(pref) = values.get(1) {
                        let pref = pref.parse::<u64>().map_err(|_| {
                            IrError::Parse(format!("invalid preferred alignment: '{part}'"))
                        })?;
                        alignment_bytes(pref, true)?;
                        if pref < abi {
                            return Err(IrError::Parse(format!(
                                "preferred alignment below ABI alignment: '{part}'"
                            )));
                        }
                    }
                    // a spec: <abi> is in bits → convert to bytes
                    dl.aggregate_align = alignment_bytes(abi, true)?;
                }
                'n' => {
                    for w in rest.split(':') {
                        let width = w.parse::<u32>().ok().filter(|w| *w > 0).ok_or_else(|| {
                            IrError::Parse(format!("invalid native integer width: '{w}'"))
                        })?;
                        dl.native_integer_widths.push(width);
                    }
                }
                'S' => {
                    let bits = rest.parse::<u64>().map_err(|_| {
                        IrError::Parse(format!("invalid stack alignment: '{part}'"))
                    })?;
                    dl.stack_align = alignment_bytes(bits, true)?;
                }
                'F' => {
                    // LLVM LangRef 的 i/n 分别表示函数指针对齐独立于／依赖于
                    // 函数显式对齐。它们都不属于 p 字段描述的指针内存槽布局。
                    // 当前优化器不据此证明地址低位；不能把这项事实套到类型 ABI。
                    let alignment = rest
                        .strip_prefix('i')
                        .or_else(|| rest.strip_prefix('n'))
                        .filter(|value| {
                            !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
                        })
                        .ok_or_else(|| IrError::Parse(format!("invalid F spec: '{part}'")))?;
                    let bits = alignment
                        .parse::<u64>()
                        .map_err(|_| IrError::Parse(format!("invalid F spec: '{part}'")))?;
                    alignment_bytes(bits, false)?;
                }
                // 非默认分配地址空间改变 alloca 语义，尚未建模时不能静默丢弃。
                'A' => {
                    let as_: u32 = rest
                        .parse()
                        .map_err(|_| IrError::Parse(format!("invalid A spec: '{}'", part)))?;
                    if as_ != 0 {
                        return Err(IrError::Parse(format!(
                            "nonzero alloca address space {as_} is not modeled"
                        )));
                    }
                }
                // 非默认函数指针地址空间同理，不能以数据指针代答。
                'P' => {
                    let as_: u32 = rest
                        .parse()
                        .map_err(|_| IrError::Parse(format!("invalid P spec: '{}'", part)))?;
                    if as_ != 0 {
                        return Err(IrError::Parse(format!(
                            "nonzero program address space {as_} is not modeled"
                        )));
                    }
                }
                _ => {
                    return Err(IrError::Parse(format!(
                        "unsupported data-layout specifier: '{part}'"
                    )));
                }
            }
        }

        // Ensure at least one address space (default: 0)
        // LLVM 的省略 p0 语义明确是 64 位默认；存在其他地址空间时也必须补 p0。
        // 这不是宿主／ISA 推断。窄目标的输入必须显式声明 p0。
        dl.pointer_layout.entry(0).or_insert((8, 8));
        dl.native_integer_widths.sort_unstable();
        dl.native_integer_widths.dedup();
        dl.validate()?;
        Ok(dl)
    }

    // ============================================================
    // Queries
    // ============================================================

    /// Get pointer size for a given address space.
    /// Falls back to address space 0 if the requested space is not found.
    pub fn pointer_size(&self, addr_space: u32) -> u32 {
        self.pointer_layout
            .get(&addr_space)
            .or_else(|| self.pointer_layout.get(&0))
            .map(|&(size, _)| size)
            .unwrap_or(8)
    }

    /// Get pointer ABI alignment for a given address space.
    pub fn pointer_align(&self, addr_space: u32) -> u32 {
        self.pointer_layout
            .get(&addr_space)
            .or_else(|| self.pointer_layout.get(&0))
            .map(|&(_, align)| align)
            .unwrap_or(8)
    }

    /// LLVM integer alignment: choose the smallest declared width at least as
    /// wide as the type, or the largest declared width if none is wide enough.
    /// The implicit LLVM table is independent of pointer width and host ISA;
    /// explicit entries override it. In particular, omitted i64 means align 4.
    pub fn integer_align(&self, bits: u32) -> u32 {
        const DEFAULTS: [(u32, u32); 5] = [(1, 1), (8, 1), (16, 2), (32, 4), (64, 4)];
        let entries = || {
            self.integer_alignments.iter().map(|(&w, &a)| (w, a)).chain(
                DEFAULTS
                    .into_iter()
                    .filter(|(w, _)| !self.integer_alignments.contains_key(w)),
            )
        };
        entries()
            .filter(|(width, _)| *width >= bits)
            .min_by_key(|(width, _)| *width)
            .or_else(|| entries().max_by_key(|(width, _)| *width))
            .expect("LLVM default integer table is nonempty")
            .1
    }

    /// Get the ABI alignment for a float of the given bit width.
    pub fn float_align(&self, bits: u16) -> u32 {
        self.float_alignments
            .get(&bits)
            .copied()
            .unwrap_or_else(|| natural_align(bits as u32))
    }

    /// Get the ABI alignment for a vector of the given total bit width.
    pub fn vector_align(&self, total_bits: u32) -> u32 {
        self.vector_alignments
            .get(&total_bits)
            .copied()
            .unwrap_or_else(|| natural_align(total_bits))
    }
}

impl Default for DataLayout {
    /// Default to x86-64 Linux (most common dev target).
    fn default() -> Self {
        Self::x86_64_linux()
    }
}

// ============================================================
// Mangling
// ============================================================

/// Name mangling scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mangling {
    /// ELF name mangling (used on Linux, BSD, etc.)
    #[default]
    Elf,
    /// Windows COFF name mangling (MSVC style)
    WindowsCoff,
    /// Mach-O name mangling (macOS/iOS)
    MachO,
}

// ============================================================
// TargetTriple
// ============================================================

/// Target triple — identifies the target architecture, vendor, OS, and environment.
///
/// Format: `<arch>-<vendor>-<os>[-<environment>]`
///
/// # 边界（v3 方案 S5 第 2 项：开放集合划边界）
///
/// 四个分量都是**开放数据**：值集合不由 IR 规范闭合，任何字符串（含本 crate
/// 不认识的架构，如 `loongarch64`、用户自定 ISA 名）都原样保留、原样往返——
/// **没有归一化表、没有"未知 → 默认"改写**。
///
/// 曾经存在的 `is_32bit()` / `is_64bit()` / `os_name()` 是反面教材：它们把架构名
/// 写成宿主侧白名单（`"x86_64" | "aarch64" | …`），表外的架构**两个都返回 false**
/// （既非 32 位也非 64 位的静默错误答案），且可能与 ISA 自己声明的 `addr_width`
/// 矛盾。指针宽度等数值的唯一来源是 ISA 数据（[`DataLayout`] 的 `p:<size>:<abi>`，
/// 由 ISA 元数据派生），**不是**这个类型。反回潮守卫见
/// `tests/open_set_boundary.rs`。
///
/// Examples:
/// - `x86_64-unknown-linux-gnu`
/// - `x86_64-pc-windows-msvc`
/// - `aarch64-apple-darwin`
/// - `riscv64-unknown-elf`
/// - `wasm32-unknown-unknown`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetTriple {
    /// Architecture: x86_64, aarch64, riscv64, riscv32, wasm32, etc.
    pub arch: ImmStr,
    /// Vendor: unknown, pc, apple, ibm, etc.
    pub vendor: ImmStr,
    /// Operating system: linux, windows, macos, none, etc.
    pub os: ImmStr,
    /// Environment: gnu, msvc, musl, elf, etc.
    pub environment: ImmStr,
}

impl TargetTriple {
    /// Parse from a string like `"x86_64-pc-windows-msvc"`.
    pub fn parse(s: &str) -> Self {
        // 环境后缀可以含目标自定义的额外分量，不能静默截断后再匹配 ABI。
        let parts: Vec<&str> = s.splitn(4, '-').collect();
        Self {
            arch: ImmStr::from(parts.first().copied().unwrap_or("unknown")),
            vendor: ImmStr::from(parts.get(1).copied().unwrap_or("unknown")),
            os: ImmStr::from(parts.get(2).copied().unwrap_or("unknown")),
            environment: ImmStr::from(parts.get(3).copied().unwrap_or("")),
        }
    }
}

impl std::fmt::Display for TargetTriple {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}-{}", self.arch, self.vendor, self.os)?;
        if !self.environment.is_empty() {
            write!(f, "-{}", self.environment)?;
        }
        Ok(())
    }
}

// ============================================================
// Helpers
// ============================================================

/// Alignment is a power-of-two byte quantity. Zero is meaningful only for
/// aggregate minimums and an unspecified stack alignment, never for scalar access.
fn alignment_bytes(bits: u64, allow_zero: bool) -> Result<u32, IrError> {
    if bits == 0 && allow_zero {
        return Ok(0);
    }
    if bits < 8 || !bits.is_multiple_of(8) || !(bits / 8).is_power_of_two() {
        return Err(IrError::Parse(format!("invalid bit alignment: {bits}")));
    }
    // 字节对齐为 u32，文本单位为 bit；先用 u64 读取，避免转换前截断。
    u32::try_from(bits / 8)
        .map_err(|_| IrError::Parse(format!("alignment exceeds u32 bytes: {bits}")))
}

/// Parse "size:abi" or "size:abi:pref" from a data layout spec part.
fn parse_size_align(s: &str) -> Option<(u32, u64)> {
    let mut parts = s.split(':');
    let size_str = parts.next()?;
    let abi_str = parts.next()?;
    let size: u32 = size_str.parse().ok()?;
    let abi: u64 = abi_str.parse().ok()?;
    if let Some(pref) = parts.next() {
        let pref = pref.parse::<u64>().ok()?;
        alignment_bytes(pref, true).ok()?;
        if pref < abi {
            return None;
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some((size, abi))
}

/// Natural alignment for a given size: rounded up to next power of 2.
fn natural_align(size: u32) -> u32 {
    size.div_ceil(8).max(1).next_power_of_two()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_default() {
        // default() = x86_64_linux（pointer_layout 等已配置）→ 非"全默认"
        assert!(!DataLayout::default().is_default());
        // 空构造（无任何配置）→ 全默认
        let empty = DataLayout {
            endianness: Endianness::Little,
            mangling: Mangling::Elf,
            pointer_layout: HashMap::new(),
            integer_alignments: HashMap::new(),
            float_alignments: HashMap::new(),
            vector_alignments: HashMap::new(),
            aggregate_align: 0,
            stack_align: 0,
            native_integer_widths: vec![],
        };
        assert!(empty.is_default(), "empty layout should be default");
    }

    #[test]
    fn test_default_layout() {
        let dl = DataLayout::default();
        assert_eq!(dl.endianness, Endianness::Little);
        assert_eq!(dl.pointer_size(0), 8);
        assert_eq!(dl.pointer_align(0), 8);
        assert_eq!(dl.integer_align(32), 4);
        assert_eq!(dl.integer_align(64), 8);
    }

    #[test]
    fn test_x86_32() {
        let dl = DataLayout::x86_32_linux();
        assert_eq!(dl.pointer_size(0), 4);
        assert_eq!(dl.pointer_align(0), 4);
        assert_eq!(dl.stack_align, 16);
    }

    #[test]
    fn test_parse_basic() {
        let dl = DataLayout::parse("e-m:e-p:64:64-i64:64-f80:128-n8:16:32:64-S128").unwrap();
        assert_eq!(dl.endianness, Endianness::Little);
        // p:64:64 → 64-bit ptr, stored as 8 bytes
        assert_eq!(dl.pointer_size(0), 8);
        assert_eq!(dl.pointer_align(0), 8);
        // i64:64 → 64-bit int alignment = 64 bits / 8 = 8 bytes
        assert_eq!(dl.integer_align(64), 8);
        // f80:128 → 80-bit float alignment = 128 bits / 8 = 16 bytes
        assert_eq!(dl.float_align(80), 16);
        assert_eq!(dl.native_integer_widths, vec![8, 16, 32, 64]);
        assert_eq!(dl.stack_align, 16);
    }

    #[test]
    fn test_parse_arm64() {
        let dl = DataLayout::parse("e-m:e-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128").unwrap();
        assert_eq!(dl.endianness, Endianness::Little);
        assert_eq!(dl.stack_align, 16);
        // pointer defaults: 8 bytes
        assert_eq!(dl.pointer_size(0), 8);
    }

    #[test]
    fn test_parse_big_endian() {
        let dl = DataLayout::parse("E-m:e-p:64:64").unwrap();
        assert_eq!(dl.endianness, Endianness::Big);
    }

    #[test]
    fn test_different_addr_spaces() {
        let mut dl = DataLayout::default();
        // Add custom addr space 1 (e.g., GPU global memory with 32-bit ptrs)
        dl.pointer_layout.insert(1, (4, 4));
        dl.pointer_layout.insert(3, (8, 8)); // addr space 3 (shared)

        assert_eq!(dl.pointer_size(0), 8); // default
        assert_eq!(dl.pointer_size(1), 4); // GPU global
        assert_eq!(dl.pointer_size(3), 8); // shared
        assert_eq!(dl.pointer_size(99), 8); // fallback to addr 0
    }

    /// 目标三元组只作**数据**：解析出的分量原样保留（含本 crate 不认识的架构名），
    /// 不提供任何"按架构名猜宽度/OS"的查询（见类型文档的边界说明）。
    #[test]
    fn test_target_triple() {
        let t = TargetTriple::parse("x86_64-pc-windows-msvc");
        assert_eq!(t.arch.as_str(), "x86_64");
        assert_eq!(t.vendor.as_str(), "pc");
        assert_eq!(t.os.as_str(), "windows");
        assert_eq!(t.environment.as_str(), "msvc");
        assert_eq!(t.to_string(), "x86_64-pc-windows-msvc");

        // 未知/自定架构同样原样保留（无归一化表）
        let t = TargetTriple::parse("loongarch64-acme-none-elf");
        assert_eq!(t.arch.as_str(), "loongarch64");
        assert_eq!(t.to_string(), "loongarch64-acme-none-elf");

        // 三段式（无 environment）：第三段是 OS，Display 不补空段
        let t3 = TargetTriple::parse("riscv64-unknown-elf");
        assert_eq!(t3.os.as_str(), "elf");
        assert_eq!(t3.environment.as_str(), "");
        assert_eq!(t3.to_string(), "riscv64-unknown-elf");

        // 四段式才带 environment
        let t4 = TargetTriple::parse("x86_64-unknown-linux-gnu");
        assert_eq!(t4.os.as_str(), "linux");
        assert_eq!(t4.environment.as_str(), "gnu");
        assert_eq!(t4.to_string(), "x86_64-unknown-linux-gnu");
    }
}
