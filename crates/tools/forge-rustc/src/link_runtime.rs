//! 最终链接单元的运行时所有者。
//!
//! 普通 CGU/rlib 只包含用户代码及外部运行时引用。运行时放入 rustc 的
//! allocator_module：普通 rlib 不归档它，bin/staticlib 的最终链接只消费一次。
//! --emit=obj 仍交付普通代码；它与其他编译器互操作时由调用方提供运行时。
//! Rust 分配器桥接按 rustc 的选择和目标布局生成，不受操作系统堆实现的限制。
//! Windows 的裸堆和动态 TLS 仍由目标 manifest 的 alloc_shim 能力约束。
//! 内存函数区分目标指针、usize 和 C int；系统 ABI 尚须逐目标接入，
//! 不能仅凭窄指针 IR 验证或添加 manifest 就宣称支持原生 32 位运行。

use crate::error::ForgeError;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;
use code_forge::forge_object::{
    ObjectData, ObjectFunction, ObjectInitializer, ObjectInput, ObjectLayout,
};
use std::path::Path;

pub(crate) fn build(
    tcx: TyCtxt<'_>,
    config: &TargetConfig,
    compilation: &crate::compile::Compilation,
    options: &CompileOptions,
    outdir: &Path,
) -> Result<Option<CompiledModule>, ForgeError> {
    use rustc_session::config::OutputType;
    use rustc_structures::CrateType;

    // 输出对象本身不是最终链接；依赖库也不能擅自选择进程级运行时所有者。
    let final_link = tcx.sess.opts.output_types.contains_key(&OutputType::Exe)
        && tcx
            .crate_types()
            .iter()
            .any(|ct| matches!(ct, CrateType::Executable | CrateType::StaticLib));
    if !final_link {
        return Ok(None);
    }
    let mut table = FuncRefTable::default();
    // rustc 决定默认或用户分配器的桥接内容；平台运行时不能取消这份选择。
    let mut functions =
        crate::alloc_runtime::build_rust_shims(tcx, &mut table, compilation, options)?;
    let mut process_data = None;
    let target_arch = format!("{:?}", tcx.sess.target.arch).to_lowercase();
    if tcx.sess.target.is_like_windows && code_forge::backend::arch::has_alloc_shim(&target_arch) {
        // 裸堆、C 内存函数和动态 TLS 属于平台运行时；布局仍来自编译目标。
        functions.extend(crate::heap_runtime::build(
            &mut table,
            compilation,
            options,
            crate::types::ir_data_layout(tcx),
        )?);
        let links_std = tcx
            .crates(())
            .iter()
            .any(|&c| tcx.crate_name(c).as_str() == "std");
        // std 使用 CRT 的 C 内存函数。裸分配入口仍服务依赖库中的 Forge TLS，
        // 与版本化 GlobalAlloc 入口不同，不能因当前 crate 链接 std 就遗漏。
        if !links_std {
            functions.extend(crate::memory_runtime::build(
                compilation,
                options,
                crate::types::ir_data_layout(tcx),
                tcx.sess.target.c_int_width,
            )?);
        }
        // TLS 可能只出现在依赖 rlib 中；当前 crate 的实例扫描不能证明它不存在。
        functions.extend(crate::tls_runtime::build_tls_runtime(
            &mut table,
            compilation,
            options,
            crate::types::ir_data_layout(tcx),
        )?);
        let tls = crate::tls_runtime::TlsLayout::new(crate::types::ir_data_layout(tcx), false)?;
        process_data = Some(tls.process_data());
    }
    if functions.is_empty() && process_data.is_none() {
        return Ok(None);
    }
    let link = compilation.object_link();
    for (_, function) in &mut functions {
        table
            .resolve_relocs(function)
            .map_err(ForgeError::Message)?;
        table
            .resolve_global_relocs(function)
            .map_err(ForgeError::Message)?;
    }
    let symbol = code_forge::ir::ir::symbol::SymbolInfo::default();
    let input = ObjectInput {
        comdats: &[],
        endianness: crate::types::ir_data_layout(tcx).endianness,
        functions: functions
            .iter()
            .map(|(name, body)| ObjectFunction {
                name,
                body: Some(body),
                symbol: &symbol,
            })
            .collect(),
        data: process_data
            .as_ref()
            .map(|(data, align)| ObjectData {
                name: crate::tls_runtime::PROCESS,
                addr_space: 0,
                size: data.len() as u64,
                allocation_size: data.len() as u64,
                alignment: *align,
                access: DataAccess::ReadWrite,
                initializer: ObjectInitializer::Bytes(data),
                symbol: &symbol,
                relocations: &[],
                is_ifunc: false,
            })
            .into_iter()
            .collect(),
    };
    // 与普通 CGU 共用消费式事务；运行时函数也允许前向引用，失败不输出文件。
    let bytes = ObjectLayout::new(config, &input, link)?.finish(&[])?;
    let name = "forge_link_runtime".to_string();
    let path = outdir.join(format!("{name}.o"));
    std::fs::write(&path, bytes).map_err(|e| ForgeError::Message(e.to_string()))?;
    Ok(Some(CompiledModule {
        name,
        kind: ModuleKind::Allocator,
        object: Some(path),
        global_asm_object: None,
        dwarf_object: None,
        bytecode: None,
        assembly: None,
        llvm_ir: None,
    }))
}
