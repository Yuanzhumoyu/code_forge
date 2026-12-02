//! 消费 rustc 的链接与可见性决定；对象出口不能把所有定义重新登记成公开强符号。
use code_forge::ir::ir::symbol::{Linkage, SymbolInfo, Visibility};
use rustc_attr_ir::Linkage as RustcLinkage;
use rustc_middle::mono::Visibility as RustcVisibility;

pub(crate) fn definition(
    linkage: RustcLinkage,
    visibility: RustcVisibility,
    coff: bool,
) -> SymbolInfo {
    SymbolInfo {
        linkage: match linkage {
            RustcLinkage::External => Linkage::External,
            RustcLinkage::AvailableExternally => Linkage::AvailableExternally,
            RustcLinkage::LinkOnceAny => Linkage::LinkOnceAny,
            RustcLinkage::LinkOnceODR => Linkage::LinkOnceODR,
            RustcLinkage::WeakAny => Linkage::WeakAny,
            RustcLinkage::WeakODR => Linkage::WeakODR,
            RustcLinkage::Internal => Linkage::Internal,
            RustcLinkage::ExternalWeak => Linkage::ExternalWeak,
        },
        // COFF 导出由 DLL 存储类与链接指令决定，没有 ELF 的动态可见性字段。
        // rustc 的 Hidden/Protected 在此格式不约束抢占，按上游对象协议投影为默认值。
        visibility: match visibility {
            _ if coff => Visibility::Default,
            RustcVisibility::Default => Visibility::Default,
            RustcVisibility::Hidden => Visibility::Hidden,
            RustcVisibility::Protected => Visibility::Protected,
        },
        ..Default::default()
    }
}

/// MIR 内联后按需补编的实例需要实体定义，不能继续标成只供优化的 AvailableExternally。
/// 隐藏弱定义允许其他 CGU 引用和独立 rlib 的同实例合并，同时不扩大 DSO 导出面。
pub(crate) fn on_demand(coff: bool) -> SymbolInfo {
    SymbolInfo {
        linkage: Linkage::WeakODR,
        visibility: if coff {
            Visibility::Default
        } else {
            Visibility::Hidden
        },
        ..Default::default()
    }
}
