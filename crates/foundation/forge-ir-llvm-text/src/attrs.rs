//! 参数/函数/内存/原子属性文本。

use crate::metadata::fmt_meta_ref;
use crate::typefmt::fmt_llvm_type;
use forge_ir::ir::dfg::Instruction;
use forge_ir::ir::function::Module;
use forge_ir::ir::immediate::Immediate;
use forge_ir::ir::types::TypeStore;
use std::fmt;

/// 同步范围必须往返保留；未知范围在解析阶段拒绝。
pub(crate) fn fmt_atomic_scope(
    f: &mut fmt::Formatter<'_>,
    instruction: &Instruction,
) -> fmt::Result {
    let info = instruction
        .atomic_info()
        .map_err(|_| fmt::Error)?
        .ok_or(fmt::Error)?;
    if info.scope == forge_ir::SynchronizationScope::SingleThread {
        write!(f, " syncscope(\"singlethread\")")?;
    }
    Ok(())
}

pub(crate) fn fmt_atomic_align(
    f: &mut fmt::Formatter<'_>,
    instruction: &Instruction,
) -> fmt::Result {
    let info = instruction
        .atomic_info()
        .map_err(|_| fmt::Error)?
        .ok_or(fmt::Error)?;
    if let Some(align) = info.align {
        write!(f, ", align {align}")?;
    }
    Ok(())
}

/// 普通内存属性行尾：`, align N`。
pub(crate) fn fmt_mem_attrs(f: &mut fmt::Formatter<'_>, instruction: &Instruction) -> fmt::Result {
    if let Some(Immediate::Uint(align)) = instruction
        .immediates
        .iter()
        // align 1 也输出（第二十九轮:原 >1 跳过致 `load ..., align 1`
        // roundtrip 后 immediates 不等——range.ll）
        .find(|im| matches!(im, Immediate::Uint(a) if *a > 0))
    {
        write!(f, ", align {align}")?;
    }
    Ok(())
}

/// 终结符尾 metadata 附加（LLVM：`ret i32 %x, !range !0` / `br ..., !prof !1`）。
pub(crate) fn fmt_term_meta(
    f: &mut fmt::Formatter<'_>,
    metadata: &[forge_ir::ir::metadata::AttachedMetadata],
    module: Option<&Module>,
) -> fmt::Result {
    for am in metadata {
        write!(f, ", !{} {}", am.kind.name(), fmt_meta_ref(module, am.node))?;
    }
    Ok(())
}

/// phi 入边值的裸格式（不带类型前缀，类型由 phi 头给出）：
/// `[ 0, %entry ]` / `[ %b, %loop ]` / `[ undef, %l ]`。
pub(crate) fn fmt_call_attrs(
    f: &mut fmt::Formatter<'_>,
    attrs: forge_ir::ir::function::FunctionAttributes,
) -> fmt::Result {
    for (flag, name) in [
        (
            forge_ir::ir::function::FunctionAttributes::NO_UNWIND,
            "nounwind",
        ),
        (
            forge_ir::ir::function::FunctionAttributes::INLINE_NEVER,
            "noinline",
        ),
        (
            forge_ir::ir::function::FunctionAttributes::INLINE_ALWAYS,
            "alwaysinline",
        ),
        (
            forge_ir::ir::function::FunctionAttributes::NO_RECURSE,
            "norecurse",
        ),
        (
            forge_ir::ir::function::FunctionAttributes::OPT_NONE,
            "optnone",
        ),
    ] {
        if attrs.contains(flag) {
            write!(f, " {name}")?;
        }
    }
    Ok(())
}

pub(crate) fn fmt_param_attrs(
    pa: &forge_ir::ir::function::ParamAttributes,
    store: &TypeStore,
) -> String {
    let mut out = String::new();
    for (on, name) in [
        (pa.signext, "signext"),
        (pa.zeroext, "zeroext"),
        (pa.noalias, "noalias"),
        (pa.noundef, "noundef"),
        (pa.readonly, "readonly"),
        (pa.writeonly, "writeonly"),
        (pa.nonnull, "nonnull"),
        (pa.nocapture, "nocapture"),
        (pa.inreg, "inreg"),
        (pa.consecutive, "consecutive"),
    ] {
        if on {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(name);
        }
    }
    for attr in [
        pa.byval
            .map(|ty| format!("byval({})", fmt_llvm_type(store, ty))),
        pa.sret
            .map(|ty| format!("sret({})", fmt_llvm_type(store, ty))),
        (pa.align != 0).then(|| format!("align {}", pa.align)),
    ]
    .into_iter()
    .flatten()
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&attr);
    }
    for extra in &pa.extra {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(extra.as_str());
    }
    out
}

pub(crate) fn rmw_op_name(im: Option<&Immediate>) -> String {
    match im.and_then(|i| i.as_u64()) {
        Some(0) => "xchg".into(),
        Some(1) => "add".into(),
        Some(2) => "sub".into(),
        Some(3) => "and".into(),
        Some(4) => "nand".into(),
        Some(5) => "or".into(),
        Some(6) => "xor".into(),
        Some(7) => "max".into(),
        Some(8) => "min".into(),
        Some(9) => "umax".into(),
        Some(10) => "umin".into(),
        Some(11) => "fadd".into(),
        Some(12) => "fsub".into(),
        _ => "add".into(),
    }
}

pub(crate) fn ordering_name(im: Option<&Immediate>) -> String {
    match im.and_then(|i| i.as_u64()) {
        Some(1) => "unordered".into(),
        Some(2) => "monotonic".into(),
        Some(3) => "acquire".into(),
        Some(4) => "release".into(),
        Some(5) => "acq_rel".into(),
        Some(6) => "seq_cst".into(),
        _ => "seq_cst".into(),
    }
}
