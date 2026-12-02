//! rustc FnAbi 查询桥。参数／返回载体在 params 投影，MIR 内存布局不再充当 ABI 分类器。
use crate::prelude::*;
use rustc_middle::ty::layout::{
    FnAbiError, FnAbiOf, FnAbiOfHelpers, FnAbiRequest, HasTyCtxt, HasTypingEnv, LayoutError,
    LayoutOfHelpers, TyAndLayout,
};
use rustc_target::callconv::PassMode;
pub(crate) mod params;

pub(crate) struct MonoLayoutCx<'tcx>(pub(crate) TyCtxt<'tcx>);
impl<'tcx> HasTyCtxt<'tcx> for MonoLayoutCx<'tcx> {
    fn tcx<'b>(&'b self) -> TyCtxt<'tcx> {
        self.0
    }
}
impl rustc_abi::HasDataLayout for MonoLayoutCx<'_> {
    fn data_layout(&self) -> &rustc_abi::TargetDataLayout {
        &self.0.data_layout
    }
}
impl<'tcx> HasTypingEnv<'tcx> for MonoLayoutCx<'tcx> {
    fn typing_env(&self) -> ty::TypingEnv<'tcx> {
        ty::TypingEnv::fully_monomorphized()
    }
}
impl rustc_target::spec::HasTargetSpec for MonoLayoutCx<'_> {
    fn target_spec(&self) -> &rustc_target::spec::Target {
        &self.0.sess.target
    }
}
impl<'tcx> LayoutOfHelpers<'tcx> for MonoLayoutCx<'tcx> {
    type LayoutOfResult = Result<TyAndLayout<'tcx>, &'tcx LayoutError<'tcx>>;
    fn handle_layout_err(
        &self,
        err: LayoutError<'tcx>,
        _: rustc_span::Span,
        _: Ty<'tcx>,
    ) -> &'tcx LayoutError<'tcx> {
        self.0.arena.alloc(err)
    }
}
impl<'tcx> FnAbiOfHelpers<'tcx> for MonoLayoutCx<'tcx> {
    type FnAbiOfResult =
        Result<&'tcx rustc_target::callconv::FnAbi<'tcx, Ty<'tcx>>, &'tcx FnAbiError<'tcx>>;
    fn handle_fn_abi_err(
        &self,
        err: FnAbiError<'tcx>,
        _: rustc_span::Span,
        _: FnAbiRequest<'tcx>,
    ) -> &'tcx FnAbiError<'tcx> {
        self.0.arena.alloc(err)
    }
}

pub(crate) fn callee_instance<'tcx>(
    tcx: TyCtxt<'tcx>,
    func: &Operand<'tcx>,
) -> Option<Instance<'tcx>> {
    let Operand::Constant(c) = func else {
        return None;
    };
    let ty::TyKind::FnDef(def_id, substs) = c.const_.ty().kind() else {
        return None;
    };
    Instance::try_resolve(
        tcx,
        ty::TypingEnv::fully_monomorphized(),
        *def_id,
        substs.skip_binder(),
    )
    .ok()
    .flatten()
    .map(|instance| body_instance(tcx, instance))
}

/// Cranelift同款后备实例：Intrinsic不是可编译的MIR项，实际函数体使用Item身份。
/// callee的ABI查询、符号登记和按需编译必须消费同一身份；LLVM内建不参与此转换。
pub(crate) fn body_instance<'tcx>(tcx: TyCtxt<'tcx>, instance: Instance<'tcx>) -> Instance<'tcx> {
    if matches!(instance.def, ty::InstanceKind::Intrinsic(_))
        && tcx
            .intrinsic(instance.def_id())
            .is_some_and(|def| !def.must_be_overridden)
    {
        Instance::new_raw(instance.def_id(), instance.args)
    } else {
        instance
    }
}

/// C 变参定义仍需入口保存区及 va_start/va_arg 协议，与调用侧传参分开验收。
pub(crate) fn varargs_def_unsupported(what: &str) -> crate::error::ForgeError {
    IrError::capability(
        "VARARGS_DEF",
        format!("{what}：尚未实现 C 变参定义的寄存器保存区与 va_start/va_arg/va_end"),
    )
    .into()
}
pub(crate) fn fn_abi_is_c_variadic<'tcx>(tcx: TyCtxt<'tcx>, instance: &Instance<'tcx>) -> bool {
    MonoLayoutCx(tcx)
        .fn_abi_of_instance(*instance, ty::List::empty())
        .is_ok_and(|abi| abi.c_variadic)
}

pub(crate) fn ir_convention<'tcx>(
    tcx: TyCtxt<'tcx>,
    compilation: &crate::compile::Compilation,
    instance: &Instance<'tcx>,
) -> Result<CallConvId, crate::error::ForgeError> {
    let abi = MonoLayoutCx(tcx)
        .fn_abi_of_instance(*instance, ty::List::empty())
        .map_err(|e| crate::error::ForgeError::Message(format!("convention FnAbi: {e:?}")))?;
    convention(tcx, compilation, abi.conv)
}

/// CanonAbi 的 Display 是前端规范名称；目标绑定负责将它解释成物理约定。
/// 选定 ISA 由调用方传入，不重选后端、不按架构分支、不将未知值回落到 C。
/// 定义、普通调用、函数指针及合成入口均经过同一条检查路径。
pub(crate) fn convention(
    tcx: TyCtxt<'_>,
    compilation: &crate::compile::Compilation,
    conv: rustc_abi::CanonAbi,
) -> Result<CallConvId, crate::error::ForgeError> {
    let target = tcx.sess.opts.target_triple.to_string();
    let name = conv.to_string();
    // 前端约定解析与机器码规划必须使用同一次 codegen_crate 的规则快照。
    compilation
        .abi()
        .resolve_frontend(compilation.isa(), &target, "rustc", &name)
        .map(|resolved| CallConvId::named(&resolved))
        .map_err(|error| IrError::capability("CALL_CONV", error.to_string()).into())
}
