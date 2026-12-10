//! 链接前缀、参数/函数属性、内存标志。

use crate::prelude::*;

pub(crate) fn mem_flags_text(flags: forge_ir::ir::mem_flags::MemFlags) -> String {
    use forge_ir::ir::mem_flags::MemFlags as M;
    let mut names: Vec<&str> = Vec::new();
    for (flag, name) in [
        (M::VOLATILE, "volatile"),
        (M::NON_TEMPORAL, "nt"),
        (M::INVARIANT, "inv"),
        (M::NO_ALIAS, "noalias"),
        (M::NOTRAP, "notrap"),
        (M::LITTLE_ENDIAN, "le"),
        (M::BIG_ENDIAN, "be"),
        (M::UNALIGNED, "unaligned"),
        (M::READ_ONLY, "readonly"),
        (M::WRITE_ONLY, "writeonly"),
        (M::HEAP, "heap"),
        (M::TLS, "tls"),
    ] {
        if flags.contains(flag) {
            names.push(name);
        }
    }
    if names.is_empty() {
        String::new()
    } else {
        format!(" mem({})", names.join(", "))
    }
}

pub(crate) fn global_prefix(gv: &forge_ir::ir::function::GlobalVariable) -> String {
    use forge_ir::ir::symbol::{DllStorageClass, Linkage, Visibility};
    let mut out = String::new();
    let link = match gv.symbol.linkage {
        Linkage::External => "",
        Linkage::Private => "private ",
        Linkage::Internal => "internal ",
        Linkage::WeakAny => "weak ",
        Linkage::WeakODR => "weak_odr ",
        Linkage::LinkOnceAny => "linkonce ",
        Linkage::LinkOnceODR => "linkonce_odr ",
        Linkage::Appending => "appending ",
        Linkage::AvailableExternally => "available_externally ",
        Linkage::Common => "common ",
        Linkage::ExternalWeak => "extern_weak ",
    };
    out.push_str(link);
    if gv.symbol.dso_local {
        out.push_str("dso_local ");
    }
    match gv.symbol.visibility {
        Visibility::Hidden => out.push_str("hidden "),
        Visibility::Protected => out.push_str("protected "),
        Visibility::Default => {}
    }
    match gv.symbol.dll_storage_class {
        DllStorageClass::DllImport => out.push_str("dllimport "),
        DllStorageClass::DllExport => out.push_str("dllexport "),
        DllStorageClass::Default => {}
    }
    if gv.symbol.unnamed_addr {
        out.push_str("unnamed_addr ");
    }
    if let Some(model) = gv.symbol.tls_model {
        out.push_str(&format!("thread_local({}) ", model.name()));
    }
    if gv.addr_space != 0 {
        out.push_str(&format!("addrspace({}) ", gv.addr_space));
    }
    out
}

pub(crate) fn param_attrs_text(
    store: &TypeStore,
    pa: &forge_ir::ir::function::ParamAttributes,
) -> String {
    let mut out = String::new();
    for (on, name) in [
        (pa.zeroext, "zeroext"),
        (pa.signext, "signext"),
        (pa.noalias, "noalias"),
        (pa.readonly, "readonly"),
        (pa.writeonly, "writeonly"),
        (pa.inreg, "inreg"),
        (pa.consecutive, "consecutive"),
        (pa.nocapture, "nocapture"),
        (pa.nonnull, "nonnull"),
        (pa.noundef, "noundef"),
    ] {
        if on {
            out.push_str(name);
            out.push(' ');
        }
    }
    if let Some(ty) = pa.byval {
        out.push_str(&format!("byval({}) ", fmt_type(store, ty)));
    }
    if let Some(ty) = pa.sret {
        out.push_str(&format!("sret({}) ", fmt_type(store, ty)));
    }
    if pa.align != 0 {
        out.push_str(&format!("align({}) ", pa.align));
    }
    for extra in &pa.extra {
        out.push_str(extra);
        out.push(' ');
    }
    out.trim_end().to_string()
}

pub(crate) fn function_attrs_text(func: &Function) -> String {
    use forge_ir::ir::function::FunctionAttributes as FA;
    let mut names: Vec<&str> = Vec::new();
    for (flag, name) in [
        (FA::INLINE_ALWAYS, "alwaysinline"),
        (FA::INLINE_NEVER, "noinline"),
        (FA::CONST, "readnone"),
        (FA::PURE, "readonly"),
        (FA::NO_RECURSE, "norecurse"),
        (FA::NO_UNWIND, "nounwind"),
        (FA::WILL_RETURN, "willreturn"),
        (FA::NO_RETURN, "noreturn"),
        (FA::READ_ONLY, "readonly"),
        (FA::WRITE_ONLY, "writeonly"),
        (FA::COLD, "cold"),
        (FA::HOT, "hot"),
        (FA::OPT_NONE, "optnone"),
        (FA::OPT_SIZE, "optsize"),
        (FA::NO_RED_ZONE, "noredzone"),
        (FA::SPECULATABLE, "speculatable"),
        (FA::NO_FRAME, "naked"),
    ] {
        if func.attributes.contains(flag) {
            names.push(name);
        }
    }
    let extras: Vec<String> = func.extra_attrs.iter().map(|s| s.to_string()).collect();
    let mut parts: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    parts.extend(extras);
    if parts.is_empty() {
        String::new()
    } else {
        format!(" attrs({})", parts.join(", "))
    }
}
