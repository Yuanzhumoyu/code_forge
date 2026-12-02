//! 只采用 Cargo 实际交付的 rlib／rmeta 文件组；完整成功消息不能由目录扫描代替。

use super::{TargetLibraries, TargetLibrary};
use serde_json::Value;
use std::path::PathBuf;

pub(super) fn libraries(output: &[u8]) -> Result<TargetLibraries, String> {
    let mut core = None;
    let mut builtins = None;
    let mut finished = false;
    for line in std::str::from_utf8(output)
        .map_err(|error| error.to_string())?
        .lines()
    {
        if !line.starts_with('{') {
            continue;
        }
        let message: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
        match message["reason"].as_str() {
            Some("build-finished") => {
                if message["success"] != true || finished {
                    return Err("Cargo 终态失败或重复".into());
                }
                finished = true;
            }
            Some("compiler-artifact") => {
                let name = message["target"]["name"].as_str().unwrap_or("");
                let destination = match name {
                    "core" => &mut core,
                    "compiler_builtins" => &mut builtins,
                    _ => continue,
                };
                if finished || destination.is_some() {
                    return Err(format!("Cargo 库消息次序或唯一性错误：{name}"));
                }
                let filenames = message["filenames"]
                    .as_array()
                    .ok_or("Cargo 缺少 filenames")?;
                let paths: Vec<_> = filenames
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .map(PathBuf::from)
                            .ok_or("Cargo 产物路径不是字符串")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let one = |extension: &str| -> Result<PathBuf, String> {
                    let files: Vec<_> = paths
                        .iter()
                        .filter(|path| path.extension().is_some_and(|value| value == extension))
                        .collect();
                    if files.len() != 1 || !files[0].is_absolute() || !files[0].is_file() {
                        return Err(format!("Cargo 未交付唯一有效 {extension}：{name}"));
                    }
                    Ok(files[0].clone())
                };
                let library = TargetLibrary {
                    rlib: one("rlib")?,
                    rmeta: one("rmeta")?,
                };
                let fresh = message["fresh"].as_bool().ok_or("Cargo 缺少 fresh 状态")?;
                *destination = Some((library, fresh));
            }
            _ => {}
        }
    }
    if !finished {
        return Err("Cargo 缺少成功的 build-finished 消息".into());
    }
    let (core, core_fresh) = core.ok_or("Cargo 缺少 core 库")?;
    let (compiler_builtins, builtins_fresh) = builtins.ok_or("Cargo 缺少 compiler_builtins 库")?;
    Ok(TargetLibraries {
        core,
        compiler_builtins,
        fresh: core_fresh && builtins_fresh,
    })
}

#[cfg(test)]
mod tests;
