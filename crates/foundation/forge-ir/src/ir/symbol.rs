//! Symbol infrastructure — linkage, visibility, comdat, TLS model.
//!
//! Provides the symbol-level attributes shared by functions and global
//! variables, modeled after LLVM's GlobalObject attributes.
//!
//! # Reference
//! - LLVM: `llvm::GlobalObject` with `LinkageTypes`, `VisibilityTypes`,
//!   `Comdat`, `ThreadLocalMode`, `UnnamedAddr`
//! - Cranelift: simpler model with just `Linkage::Local/Exported/Preemptible`

use crate::util::imm_str::ImmStr;

// ============================================================
// Visibility
// ============================================================

/// Symbol visibility — controls whether a symbol is visible to other
/// dynamic shared objects (DSOs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Visibility {
    /// Default visibility — visible to all DSOs, may be preempted.
    #[default]
    Default,
    /// Hidden visibility — visible within the current DSO only.
    /// Enables more aggressive optimizations (inlining, constant propagation).
    Hidden,
    /// Protected visibility — visible to all DSOs but not preemptible.
    /// The symbol cannot be overridden by another DSO.
    Protected,
}

impl std::fmt::Display for Visibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Visibility::Default => write!(f, "default"),
            Visibility::Hidden => write!(f, "hidden"),
            Visibility::Protected => write!(f, "protected"),
        }
    }
}

// ============================================================
// Linkage
// ============================================================

/// Symbol linkage — controls how a symbol is resolved at link time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Linkage {
    /// External linkage — globally visible, may be referenced from other
    /// translation units. This is the default for normal functions/globals.
    #[default]
    External,
    /// Available externally — definition exists elsewhere, but this
    /// definition may be used for inlining/optimization. May be discarded.
    AvailableExternally,
    /// Link-once (Any) — merged with other definitions of the same name.
    /// The linker may choose any copy.
    LinkOnceAny,
    /// Link-once (ODR) — merged with other definitions under ODR guarantee.
    /// All definitions must be identical.
    LinkOnceODR,
    /// Weak (Any) — like LinkOnceAny but remains even if unreferenced.
    WeakAny,
    /// Weak (ODR) — like LinkOnceODR but remains even if unreferenced.
    WeakODR,
    /// Appending — appended to a section (e.g., `llvm.global_ctors`).
    Appending,
    /// Internal — module-local, like `static` in C. Not in symbol table.
    Internal,
    /// Private — like Internal but no name in symbol table at all.
    /// Used for stripped debug builds.
    Private,
    /// External weak — weak with external default (C `__attribute__((weak))`).
    ExternalWeak,
    /// Common — tentative definition (C `int x;` without initializer).
    Common,
}

impl Linkage {}

impl std::fmt::Display for Linkage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Linkage::External => "external",
            Linkage::AvailableExternally => "available_externally",
            Linkage::LinkOnceAny => "linkonce_any",
            Linkage::LinkOnceODR => "linkonce_odr",
            Linkage::WeakAny => "weak_any",
            Linkage::WeakODR => "weak_odr",
            Linkage::Appending => "appending",
            Linkage::Internal => "internal",
            Linkage::Private => "private",
            Linkage::ExternalWeak => "extern_weak",
            Linkage::Common => "common",
        };
        write!(f, "{}", s)
    }
}

// ============================================================
// DllStorageClass
// ============================================================

/// DLL storage class — controls import/export on Windows targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DllStorageClass {
    /// Not a DLL import/export.
    #[default]
    Default,
    /// Import from a DLL.
    DllImport,
    /// Export to a DLL.
    DllExport,
}

// ============================================================
// TlsModel
// ============================================================

/// 与目标声明共用的访问模型，符号属性不再维护独立枚举。
pub use super::tls::TlsModel;

// ============================================================
// ComdatKind
// ============================================================

/// 源 COMDAT 的选择规则；对应 LLVM IR，不直接等于某个对象格式的数字编码。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComdatKind {
    /// 链接器可任选一个完整组副本，所有成员共同保留或丢弃。
    Any,
    /// 所有副本必须逐位相同，否则链接失败。
    ExactMatch,
    /// 按组的主段大小选择最大副本；关联段跟随主段，不能各自选择。
    Largest,
    /// 不执行去重；COFF 投影为 NODUPLICATES，ELF 对应非去重的段组。
    NoDeduplicate,
    /// 所有副本的主段大小必须相同，否则链接失败。
    SameSize,
}

impl std::fmt::Display for ComdatKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Any => "any",
            Self::ExactMatch => "exactmatch",
            Self::Largest => "largest",
            Self::NoDeduplicate => "nodeduplicate",
            Self::SameSize => "samesize",
        })
    }
}

// ============================================================
// ComdatId
// ============================================================

/// 所属模块内的组编号；必须与该模块的组目录一起传递。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ComdatId(pub u32);

// ============================================================
// Comdat
// ============================================================

/// 源段组的身份与选择契约，供多个编译单元共同定义的符号使用。
/// 函数和数据通过 ComdatId 引用同一目录；组内成员共用链接生存期。
#[derive(Clone, Debug)]
pub struct Comdat {
    /// 组名提供跨对象选择身份，不要求等于每个成员的名字。
    pub name: ImmStr,
    /// 源选择规则，由对象出口核对目标格式是否能准确表达。
    pub kind: ComdatKind,
}

// ============================================================
// SymbolInfo
// ============================================================

/// Symbol-level attributes shared by all global objects
/// (functions and global variables).
#[derive(Clone, Debug, Default)]
pub struct SymbolInfo {
    /// Linkage type.
    pub linkage: Linkage,
    /// Visibility.
    pub visibility: Visibility,
    /// DLL storage class (Windows only).
    pub dll_storage_class: DllStorageClass,
    /// Custom section name (if placed in a specific section).
    pub section: Option<ImmStr>,
    /// 所属模块组目录中的编号，函数和数据共用该目录。
    pub comdat: Option<ComdatId>,
    /// Thread-local storage model (if TLS).
    pub tls_model: Option<TlsModel>,
    /// The address of this symbol is not significant.
    /// Enables merging of identical symbols.
    pub unnamed_addr: bool,
    /// The symbol can be safely discarded if unused.
    pub can_discard: bool,
    /// `dso_local` — 地址不会跨 DSO 抢占（允许直接访问优化）。
    pub dso_local: bool,
}

impl SymbolInfo {
    /// Create a new default (external, default visibility) symbol.
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_symbol_info_default() {
        let info = SymbolInfo::default();
        assert_eq!(info.linkage, Linkage::External);
        assert_eq!(info.visibility, Visibility::Default);
        assert!(info.section.is_none());
        assert!(info.comdat.is_none());
        assert!(info.tls_model.is_none());
    }
}
