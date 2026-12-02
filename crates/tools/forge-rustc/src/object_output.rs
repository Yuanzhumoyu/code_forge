//! 对象交付边界：所有 CGU 和汇编完成后才组装输出；链接与 --emit=obj 消费同一份内容。

use crate::prelude::*;
use rustc_session::config::{OutFileName, OutputType};
use std::io::Write;

/// 先在内存中完成合成验证，再更新 CompiledModule 和用户请求的对象。
/// 链接器会清理 CompiledModule.object：同时请求链接时保留私有组成对象，
/// 不能把用户请求保留的 .obj 登记成链接临时文件。仅对象输出才迁移单模块路径。
/// 合成失败不会发布输出；文件写入仍可能因 I/O 失败而部分完成，不承诺文件系统事务。
pub(crate) fn deliver(
    tcx: TyCtxt<'_>,
    config: &TargetConfig,
    modules: &mut [CompiledModule],
) -> Result<(), String> {
    let requested = tcx
        .sess
        .opts
        .output_types
        .contains_key(&OutputType::Object)
        .then(|| tcx.output_filenames(()).path(OutputType::Object));
    // 普通链接直接消费已写出的 CGU 对象；无汇编、无对象输出请求时无需读回全部字节。
    if requested.is_none() && modules.iter().all(|m| m.global_asm_object.is_none()) {
        return Ok(());
    }
    let mut objects = Vec::with_capacity(modules.len());
    for module in modules.iter() {
        let path = module.object.as_ref().ok_or("模块缺少普通对象")?;
        let code = std::fs::read(path).map_err(|e| format!("读取 {}：{e}", path.display()))?;
        let bytes = if let Some(asm) = &module.global_asm_object {
            let asm_bytes =
                std::fs::read(asm).map_err(|e| format!("读取 {}：{e}", asm.display()))?;
            code_forge::forge_object::compose_objects(config, &[&code, &asm_bytes])
                .map_err(|e| e.to_string())?
        } else {
            code
        };
        objects.push(bytes);
    }
    let combined = if requested.is_some() && objects.len() > 1 {
        Some(
            code_forge::forge_object::compose_objects(
                config,
                &objects.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            )
            .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };

    for (module, bytes) in modules.iter_mut().zip(&objects) {
        if module.global_asm_object.is_some() {
            let path = module.object.as_ref().expect("前面已验证");
            std::fs::write(path, bytes).map_err(|e| format!("写入 {}：{e}", path.display()))?;
            // 汇编已经并入普通对象；再次交给 rustc 会产生重复定义。
            module.global_asm_object = None;
        }
    }
    if let Some(want) = requested {
        let bytes = combined
            .as_ref()
            .or_else(|| objects.first())
            .ok_or("没有可交付对象")?;
        match want {
            OutFileName::Stdout => std::io::stdout()
                .lock()
                .write_all(bytes)
                .map_err(|e| format!("写对象到 stdout：{e}"))?,
            OutFileName::Real(path) => {
                std::fs::write(&path, bytes)
                    .map_err(|e| format!("写入 {}：{e}", path.display()))?;
                if modules.len() == 1 && !tcx.sess.opts.output_types.contains_key(&OutputType::Exe)
                {
                    let old = modules[0].object.replace(path.clone()).expect("前面已验证");
                    if old != path
                        && tcx.output_filenames(()).single_output_file.is_some()
                        && !tcx.sess.opts.cg.save_temps
                    {
                        std::fs::remove_file(&old)
                            .map_err(|e| format!("清理 {}：{e}", old.display()))?;
                    }
                }
            }
        }
    }
    Ok(())
}
