//! Rust 分配器桥接。裸 Windows 堆与 C 内存函数由各自的运行时模块实现。
//! Rust 的全局分配入口经过 rustc 版本化符号改名，由用户的 #[global_allocator]
//! 定义或通过 rustc 方法表转发到 std。此模块只由最终链接的运行时所有者构建。

use crate::compile::Compilation;
use crate::error::ForgeError;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;
use crate::runtime_layout::RuntimeLayout;
use rustc_ast::expand::allocator::{AllocatorMethod, AllocatorTy};

/// 消费 rustc 的分配器选择：Default 转发到 std 的 __rdl_*，Global 保留用户定义。
/// 稳定性标记与默认 OOM 入口也按同一份方法表生成，不猜测名字或替换用户错误处理器。
pub(crate) fn build_rust_shims(
    tcx: TyCtxt<'_>,
    table: &mut FuncRefTable,
    compilation: &Compilation,
    options: &CompileOptions,
) -> Result<Vec<(String, CompiledFunction)>, ForgeError> {
    use rustc_ast::expand::allocator::{
        NO_ALLOC_SHIM_IS_UNSTABLE, default_fn_name, global_fn_name,
    };
    let Some(kind) = rustc_codegen_ssa::base::allocator_kind_for_codegen(tcx) else {
        return Ok(Vec::new());
    };
    let target = RuntimeLayout::new(
        crate::types::ir_data_layout(tcx),
        crate::trace::trace_enabled("IR", compilation.traces()),
    )?;
    let marker = rustc_symbol_mangling::mangle_internal_symbol(tcx, NO_ALLOC_SHIM_IS_UNSTABLE);
    let mut b = target.builder(&marker, FunctionSignature::new(&[], &[]));
    b.create_entry_block();
    b.ret(&[]);
    let f = b.finish()?;
    let mut out = vec![(marker, compilation.compile(&f, options)?)];
    for method in rustc_codegen_ssa::base::allocator_shim_contents(tcx, kind) {
        let name = rustc_symbol_mangling::mangle_internal_symbol(tcx, &global_fn_name(method.name));
        let callee =
            rustc_symbol_mangling::mangle_internal_symbol(tcx, &default_fn_name(method.name));
        let f = shim(&target, &name, FuncRef::new(table.intern(&callee)), &method)?;
        out.push((name, compilation.compile(&f, options)?));
    }
    Ok(out)
}

fn shim(
    target: &RuntimeLayout,
    name: &str,
    callee: FuncRef,
    method: &AllocatorMethod,
) -> Result<Function, ForgeError> {
    let mut params = Vec::new();
    for input in method.inputs {
        match input.ty {
            // Layout 按 rustc 的方法表展开为两个目标 usize，不能绑定到宿主 I64。
            AllocatorTy::Layout => {
                params.extend([(target.size_ty, "size"), (target.size_ty, "align")])
            }
            AllocatorTy::Ptr => params.push((TypeId::PTR, "ptr")),
            AllocatorTy::Usize => params.push((target.size_ty, "size")),
            _ => {
                return Err(ForgeError::Message(
                    "unsupported allocator shim input".into(),
                ));
            }
        }
    }
    let results = match method.output {
        AllocatorTy::ResultPtr => vec![TypeId::PTR],
        AllocatorTy::Unit | AllocatorTy::Never => Vec::new(),
        _ => {
            return Err(ForgeError::Message(
                "unsupported allocator shim output".into(),
            ));
        }
    };
    let mut b = target.builder(name, FunctionSignature::new(&params, &results));
    let (_, values) = b.create_entry_block();
    let output = b.call(callee, &values, &results);
    if matches!(method.output, AllocatorTy::Never) {
        b.unreachable();
    } else {
        b.ret(&output);
    }
    Ok(b.finish()?)
}

#[cfg(test)]
mod tests;
