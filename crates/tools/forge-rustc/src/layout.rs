//! Rust 内存布局与调试信息。ABI 载体分类位于 abi::params，不能由对象大小猜测。
use crate::prelude::*;

pub fn layout_bytes<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> u32 {
    let layout = tcx
        .layout_of(ty::PseudoCanonicalInput {
            typing_env: ty::TypingEnv::fully_monomorphized(),
            value: ty,
        })
        .unwrap_or_else(|e| {
            tcx.dcx()
                .fatal(format!("code-forge: layout for {ty}: {e:?}"))
        });
    u32::try_from(layout.size.bytes()).unwrap_or_else(|_| {
        tcx.dcx()
            .fatal("code-forge: object size exceeds lowering range")
    })
}

pub fn layout_align<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> u32 {
    let layout = tcx
        .layout_of(ty::PseudoCanonicalInput {
            typing_env: ty::TypingEnv::fully_monomorphized(),
            value: ty,
        })
        .unwrap_or_else(|e| {
            tcx.dcx()
                .fatal(format!("code-forge: alignment for {ty}: {e:?}"))
        });
    u32::try_from(layout.align.bytes()).unwrap_or_else(|_| {
        tcx.dcx()
            .fatal("code-forge: alignment exceeds lowering range")
    })
}
