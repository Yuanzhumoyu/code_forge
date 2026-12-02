//! 生成管线的机器码、符号身份与重定位产物。

use crate::machine::cfi::FunctionCfi;
use forge_ir::ImmStr;

/// A compiled function with its machine code and relocation information.
#[derive(Debug, Clone)]
pub struct CompiledFunction {
    /// 编译请求的不可变目标事实。单函数、类型擦除和插件出口都必须保留；
    /// 手工机器码也须明确提供，不能从消费者或首条指令推断。Arc 不跨插件 ABI。
    pub target: std::sync::Arc<crate::TargetSpec>,
    /// 最终代码入口对齐（字节、非零），由后端合并编码边界与函数要求。
    /// 属于机器码产物，不能只存在于模块/JIT 包装；插件与对象出口必须保留。
    /// 可以是非二次幂，不能表示它的对象格式应明确拒绝。
    pub alignment: u32,
    pub code: Vec<u8>,
    pub relocations: Vec<Relocation>,
    pub code_size: usize,
    /// 机器码偏移与完整源码位置。文件、行、列必须一起传输；不同文件的同一
    /// 行号不是同一个位置。文件编号由最终 DWARF CU 分配，与目标指针宽度无关。
    pub line_entries: Vec<(u32, forge_ir::SourceLocation)>,
    /// 后端在实际帧指令结束处记录的 CFI，含函数自己的入口规则和帧寄存器。
    /// 编译结果跨插件、模块和对象边界时必须完整保留；不允许消费者按架构名补全。
    pub cfi: Option<FunctionCfi>,
    /// 静态对象的最终帧位置，id 对应输入 IR 的 Alloca 指令编号。
    /// 优化删除的对象不出现；调试消费者不得为缺失对象猜测位置。
    pub stack_objects: Vec<StackObjectLocation>,
}

impl CompiledFunction {
    /// 发射、传输和对象出口共用模式门禁，不能只检查 JIT 包装后的产物。
    pub fn validate_relocation_model(&self) -> Result<(), crate::IrError> {
        for relocation in &self.relocations {
            relocation.kind.validate()?;
            if relocation.kind.tls_kind().is_some()
                && !matches!(
                    relocation.symbol,
                    SymbolRef::Named(_) | SymbolRef::Global(_) | SymbolRef::Runtime(_)
                )
            {
                return Err(forge_ir::ir::tls::unsupported(
                    "TLS relocation must refer to a global or runtime TLS symbol",
                ));
            }
        }
        // COFF 映像由加载器修正基址重定位；其他 PIC 代码不能靠绝对字段取址。
        // 只消费对象格式，不按 ISA 名称或宿主系统推断链接能力。
        if self.target.relocation_model() == crate::RelocationModel::Pic
            && self.target.object_target().map(|target| target.format())
                != Some(crate::object::BinaryFormat::Coff)
            && self
                .relocations
                .iter()
                .any(|reloc| reloc.kind.is_absolute())
        {
            return Err(crate::IrError::capability(
                "RELOCATION_MODEL",
                "PIC code contains an absolute address relocation",
            ));
        }
        Ok(())
    }
}

/// 对象地址 = align_up(FP + offset, align)。offset 已包含目标帧的局部区平移，
/// align 来自真实分配要求，表达式按目标指针宽度求值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackObjectLocation {
    pub id: u32,
    pub offset: i32,
    pub align: u32,
}

/// 重定位目标的身份；局部引用只在拥有该产物的模块／编译任务内有效。
/// 名字是原样字符串，`G0`、`@0` 都可以是普通名字，不能按前缀重新解释。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SymbolRef {
    Named(ImmStr),
    /// 后端插入的运行时依赖，只能由该编译产物的实例能力解析。
    /// 不进入用户／模块名称目录；对象出口保留名字交给系统链接器。
    /// TLS 位置可引用链接器拥有的模块身份；存储种类由重定位契约提供，不能改写已有普通符号。
    Runtime(ImmStr),
    Function(forge_ir::FuncRef),
    Global(forge_ir::GlobalId),
    /// 当前 CompiledFunction 内的字节偏移；允许尾后位置，最终地址由消费者确定。
    CodeOffset(u64),
}

impl SymbolRef {
    pub fn named(name: impl Into<ImmStr>) -> Self {
        Self::Named(name.into())
    }

    /// 仅获取拼写，不抹除身份；进程链接器必须先区分 Runtime，不能直接查普通目录。
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Named(name) | Self::Runtime(name) => Some(name),
            Self::Function(_) | Self::Global(_) | Self::CodeOffset(_) => None,
        }
    }

    /// 仅解析函数内地址；偏移与加法均检查，不能落入其他函数或绕回地址空间。
    pub fn code_address(&self, base: u64, size: usize) -> Result<Option<u64>, crate::IrError> {
        let Self::CodeOffset(offset) = self else {
            return Ok(None);
        };
        if u128::from(*offset) > size as u128 {
            return Err(crate::IrError::Emit(
                "local code reference exceeds function".into(),
            ));
        }
        base.checked_add(*offset)
            .map(Some)
            .ok_or_else(|| crate::IrError::Emit("local code address overflow".into()))
    }
}

impl std::fmt::Display for SymbolRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(name) => write!(f, "symbol {name:?}"),
            Self::Runtime(name) => write!(f, "runtime {name:?}"),
            Self::Function(id) => write!(f, "function[{}]", id.index()),
            Self::Global(id) => write!(f, "global[{}]", id.index()),
            Self::CodeOffset(offset) => write!(f, "code+{offset}"),
        }
    }
}

/// A relocation record within compiled code.
#[derive(Debug, Clone)]
pub struct Relocation {
    pub offset: usize,
    pub kind: RelocKind,
    /// 本字段的编码端序，由发射器记录。指令字、内嵌整数与数据对象可以采用
    /// 不同端序；链接器不得从 IR DataLayout、对象头或当前宿主重新推导。
    pub endian: forge_ir::Endianness,
    /// 谱面 `[asm.reloc.<名>]` 的**语义名**（v27 M6-98）。空 = 未命名（x86 的
    /// Call/Global 走对象库的 Generic 映射；arm64 的 `BL` 声明 `call26`，由
    /// **目标约定数据**把它映射成链接器重定位类型 —— 对象层不再有 arch 分支）。
    pub reloc: ImmStr,
    pub symbol: SymbolRef,
    pub addend: i64,
}

/// 要解析的地址身份与字段的寻址基准相互独立；GOT 槽保存完整目标指针。
/// TLS 槽不在这个目录中，普通地址消费者不能擅自提供线程位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocationTarget {
    Direct,
    Got,
}

/// 链接地址的数学基准。page_bits 属于目标重定位契约，与宿主内存页无关。
/// 页相对先分别对齐目标及修正后的PC，再求差；不能对已有差值截掉低位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressBase {
    Absolute,
    Relative { adjustment: i8, page_bits: u8 },
}

impl AddressBase {
    pub fn resolve(self, target: u64, addend: i64, site: u64) -> Result<i128, crate::IrError> {
        self.validate()?;
        let target = i128::from(target) + i128::from(addend);
        Ok(match self {
            Self::Absolute => target,
            Self::Relative {
                adjustment,
                page_bits,
            } => {
                let mask = !((1i128 << page_bits) - 1);
                (target & mask) - ((i128::from(site) - i128::from(adjustment)) & mask)
            }
        })
    }

    fn validate(self) -> Result<(), crate::IrError> {
        if matches!(
            self,
            Self::Relative {
                page_bits: 64..,
                ..
            }
        ) {
            return Err(crate::IrError::Emit(
                "relocation page exceeds address carrier".into(),
            ));
        }
        Ok(())
    }
}

/// 架构无关的链接计算；地址身份、PC基准与指令位段分别由共享模型和目标声明负责。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocKind {
    Address {
        width: u32,
        target: RelocationTarget,
        base: AddressBase,
    },
    /// 原生 TLS 位置；普通装载器没有模块编号、线程偏移或描述符提供者时必须拒绝。
    Tls {
        width: u32,
        kind: forge_ir::TlsRelocationKind,
        /// 指令字段是否相对 PC；由目标声明，不能由 GOT 槽内容推导。
        relative: bool,
        adjustment: i8,
    },
}

impl RelocKind {
    pub const ABS4: Self = Self::absolute(4);
    pub const ABS8: Self = Self::absolute(8);
    pub const REL4: Self = Self::relative(4, -4);
    pub const REL8: Self = Self::relative(8, -8);
    pub const REL1: Self = Self::relative(1, -1);
    pub const CALL: Self = Self::relative(4, -4);
    pub const CALL_IND: Self = Self::absolute(8);

    pub const fn address(width: u32, target: RelocationTarget, base: AddressBase) -> Self {
        Self::Address {
            width,
            target,
            base,
        }
    }

    pub const fn absolute(width: u32) -> Self {
        Self::address(width, RelocationTarget::Direct, AddressBase::Absolute)
    }

    pub const fn relative(width: u32, adjustment: i8) -> Self {
        Self::address(
            width,
            RelocationTarget::Direct,
            AddressBase::Relative {
                adjustment,
                page_bits: 0,
            },
        )
    }

    pub const fn got_relative(width: u32, adjustment: i8) -> Self {
        Self::address(
            width,
            RelocationTarget::Got,
            AddressBase::Relative {
                adjustment,
                page_bits: 0,
            },
        )
    }

    /// 数学值只在此计算一次；符号附加值与 PC 基准修正相互独立。
    pub fn resolve(self, target: u64, addend: i64, site: u64) -> Result<i128, crate::IrError> {
        match self {
            Self::Address { base, .. } => base.resolve(target, addend, site),
            Self::Tls { .. } => Err(crate::IrError::Emit(
                "TLS relocation requires the target TLS linker/provider; ordinary symbol addresses cannot resolve it".into(),
            )),
        }
    }
    /// 补丁宽度（字节）——由 ISA/后端声明，**不设白名单/上限**。
    pub fn width_bytes(self) -> u32 {
        match self {
            Self::Address { width, .. } | Self::Tls { width, .. } => width,
        }
    }

    pub fn is_relative(self) -> bool {
        matches!(
            self,
            Self::Address {
                base: AddressBase::Relative { .. },
                ..
            } | Self::Tls { relative: true, .. }
        )
    }

    pub fn needs_got(self) -> bool {
        matches!(
            self,
            Self::Address {
                target: RelocationTarget::Got,
                ..
            }
        )
    }

    /// 只有直接绝对字段需要基址重定位；页内GOT字段由目标编码声明投影，不能误拒绝。
    pub fn is_absolute(self) -> bool {
        matches!(
            self,
            Self::Address {
                target: RelocationTarget::Direct,
                base: AddressBase::Absolute,
                ..
            }
        )
    }

    pub const fn page_bits(self) -> u8 {
        match self {
            Self::Address {
                base: AddressBase::Relative { page_bits, .. },
                ..
            } => page_bits,
            _ => 0,
        }
    }

    /// 普通 GOT 消费者不能据此为 TLS 创建存放绝对地址的槽。
    pub const fn tls_kind(self) -> Option<forge_ir::TlsRelocationKind> {
        match self {
            Self::Tls { kind, .. } => Some(kind),
            _ => None,
        }
    }

    /// 格式中的 PC 基准修正；TLS 块偏移没有 PC 基准。
    pub const fn adjustment(self) -> i8 {
        match self {
            Self::Address {
                base: AddressBase::Absolute,
                ..
            } => 0,
            Self::Address {
                base: AddressBase::Relative { adjustment, .. },
                ..
            }
            | Self::Tls { adjustment, .. } => adjustment,
        }
    }

    /// 插件帧共用规范标签；TLS 位置使用共享目录，不在帧两侧重复枚举编号。
    pub fn wire_parts(self) -> (u32, u32, i8) {
        let tag = match self {
            Self::Address {
                target: RelocationTarget::Direct,
                base: AddressBase::Absolute,
                ..
            } => 0,
            Self::Address {
                target: RelocationTarget::Direct,
                ..
            } => 1 | (u32::from(self.page_bits()) << 16),
            Self::Address {
                target: RelocationTarget::Got,
                ..
            } => {
                2 | (if self.is_relative() { 1 << 8 } else { 0 })
                    | (u32::from(self.page_bits()) << 16)
            }
            Self::Tls { kind, relative, .. } => {
                (3 + kind.wire_tag()) | if relative { 1 << 8 } else { 0 }
            }
        };
        (tag, self.width_bytes(), self.adjustment())
    }

    pub fn from_wire_parts(tag: u32, width: u32, adjustment: i8) -> Result<Self, crate::IrError> {
        let base = || {
            if tag & (1 << 8) != 0 || tag & 0xff == 1 {
                AddressBase::Relative {
                    adjustment,
                    page_bits: (tag >> 16) as u8,
                }
            } else {
                AddressBase::Absolute
            }
        };
        let kind = match tag & 0xff {
            0 => Self::absolute(width),
            1 => Self::address(width, RelocationTarget::Direct, base()),
            2 => Self::address(width, RelocationTarget::Got, base()),
            tls => {
                let kind = forge_ir::TlsRelocationKind::from_wire_tag(tls - 3)
                    .ok_or_else(|| crate::IrError::Emit("unknown TLS relocation kind".into()))?;
                Self::Tls {
                    width,
                    kind,
                    relative: tag & (1 << 8) != 0,
                    adjustment,
                }
            }
        };
        kind.validate()?;
        // 回编码核对所有保留位，防止截窄page_bits或绝对基准修正被静默吞掉。
        if kind.wire_parts() != (tag, width, adjustment) {
            return Err(crate::IrError::Emit("noncanonical relocation kind".into()));
        }
        Ok(kind)
    }

    /// 手写产物和协议编码同样校验，禁止仅在解码端拒绝自己生成的非规范记录。
    pub fn validate(self) -> Result<(), crate::IrError> {
        if self.width_bytes() == 0 {
            return Err(crate::IrError::Emit(
                "relocation field width must be nonzero".into(),
            ));
        }
        if let Self::Address { base, .. } = self {
            base.validate()?;
        }
        if let Self::Tls {
            kind,
            relative,
            adjustment,
            ..
        } = self
        {
            if relative && !kind.allows_pc_relative() {
                return Err(crate::IrError::Emit(
                    "TLS block offset or call marker cannot use a PC base".into(),
                ));
            }
            if !relative && adjustment != 0 {
                return Err(crate::IrError::Emit(
                    "TLS relocation without a PC base has no PC adjustment".into(),
                ));
            }
        }
        Ok(())
    }

    /// 普通地址链接器在符号解析、分配槽和写入字段前调用此门禁。
    pub fn require_address_resolution(self) -> Result<(), crate::IrError> {
        self.validate()?;
        if self.tls_kind().is_some() {
            return Err(forge_ir::ir::tls::unsupported(
                "TLS relocation requires the target TLS linker/provider",
            ));
        }
        Ok(())
    }
}
