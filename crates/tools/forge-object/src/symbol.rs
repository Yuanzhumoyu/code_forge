//! 源符号属性到对象格式的投影；可见性不是 ISA 能力，也不是符号的存储种类。
use forge_ir::IrError;
use forge_ir::ir::symbol::{DllStorageClass, Linkage, SymbolInfo, Visibility};
use object::write::{SectionId, SymbolId};
use object::{BinaryFormat, SymbolFlags, SymbolKind, SymbolScope};

pub(crate) struct Attributes {
    pub scope: SymbolScope,
    pub flags: SymbolFlags<SectionId, SymbolId>,
    pub weak: bool,
}

/// TLS 是数据的存储身份；地址访问模型不改变 STT_TLS 定义及声明的种类。
pub(crate) fn data_kind(info: &SymbolInfo) -> SymbolKind {
    if info.tls_model.is_some() {
        SymbolKind::Tls
    } else {
        SymbolKind::Data
    }
}

pub(crate) fn attributes(
    format: BinaryFormat,
    info: &SymbolInfo,
    kind: SymbolKind,
    declaration: bool,
) -> Result<Attributes, IrError> {
    let local = matches!(info.linkage, Linkage::Internal | Linkage::Private);
    let weak = matches!(
        info.linkage,
        Linkage::WeakAny
            | Linkage::WeakODR
            | Linkage::LinkOnceAny
            | Linkage::LinkOnceODR
            | Linkage::ExternalWeak
    );
    if (info.tls_model.is_some() && (format != BinaryFormat::Elf || kind != SymbolKind::Tls))
        || info.section.is_some()
        || info.dll_storage_class != DllStorageClass::Default
        || !matches!(
            info.linkage,
            Linkage::External
                | Linkage::Internal
                | Linkage::Private
                | Linkage::WeakAny
                | Linkage::WeakODR
                | Linkage::LinkOnceAny
                | Linkage::LinkOnceODR
                | Linkage::ExternalWeak
        )
        || (declaration && !matches!(info.linkage, Linkage::External | Linkage::ExternalWeak))
        || (info.linkage == Linkage::ExternalWeak && !declaration)
        || (weak
            && !matches!(
                format,
                BinaryFormat::Elf | BinaryFormat::MachO | BinaryFormat::Coff
            ))
        || (local && info.visibility != Visibility::Default)
    {
        return Err(IrError::Unsupported(
            "symbol requires a specialized object symbol model".into(),
        ));
    }
    // unnamed_addr/can_discard 是允许合并或丢弃的提示，不要求 writer 执行优化。
    // dso_local 约束代码生成的抢占假设，不等于 hidden；不能据它隐藏公共定义。
    let scope = if local {
        SymbolScope::Compilation
    } else if info.visibility == Visibility::Hidden {
        // Linkage 仅在静态链接单元可见，编码器据它写 ELF hidden / Mach-O N_PEXT。
        SymbolScope::Linkage
    } else {
        // 默认及 Protected 定义对其他链接单元可见；COFF 动态导出另需显式 DLL
        // 指令，此 scope 本身不会生成 .drectve。
        SymbolScope::Dynamic
    };
    let flags = match format {
        BinaryFormat::Elf => {
            let binding = if local {
                object::elf::STB_LOCAL
            } else if weak {
                object::elf::STB_WEAK
            } else {
                object::elf::STB_GLOBAL
            };
            let kind = match kind {
                SymbolKind::Text => object::elf::STT_FUNC,
                SymbolKind::Data => object::elf::STT_OBJECT,
                SymbolKind::Tls => object::elf::STT_TLS,
                _ => object::elf::STT_NOTYPE,
            };
            let visibility = match info.visibility {
                Visibility::Default => object::elf::STV_DEFAULT,
                Visibility::Hidden => object::elf::STV_HIDDEN,
                Visibility::Protected => object::elf::STV_PROTECTED,
            };
            // 声明也保留种类和可见性；object 默认把未定义 Text/Data 写成 NOTYPE。
            SymbolFlags::Elf {
                st_info: binding | kind,
                st_other: visibility.into(),
            }
        }
        BinaryFormat::MachO if info.visibility != Visibility::Protected => SymbolFlags::None,
        _ if info.visibility == Visibility::Default => SymbolFlags::None,
        _ => {
            return Err(IrError::Unsupported(format!(
                "{format:?} cannot represent {} symbol visibility",
                info.visibility
            )));
        }
    };
    Ok(Attributes { scope, flags, weak })
}
