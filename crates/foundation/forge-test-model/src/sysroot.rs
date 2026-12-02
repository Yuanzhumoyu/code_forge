//! 客体 core 与 compiler_builtins 交给 Cargo build-std 管理，不按文件存在推断缓存有效。
//! 目标、编译器身份、源码、特性及 profile 进入 Cargo 指纹；不同测试共用同一构建入口。

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod messages;

const MANIFEST: &str = r#"[package]
name = "forge-guest-sysroot"
version = "0.0.0"
edition = "2024"
publish = false

[workspace]

[profile.dev]
opt-level = 2
debug = 0
debug-assertions = false
overflow-checks = false
incremental = false
panic = "abort"
"#;

#[derive(Debug)]
pub struct TargetLibraries {
    pub core: TargetLibrary,
    pub compiler_builtins: TargetLibrary,
    /// 只有 Cargo 确认两个库的完整构建身份均未变化时才为 true。
    pub fresh: bool,
}

/// 编译器读取完整元数据，独立链接器读取机器码；两件产物来自同一 Cargo 消息。
#[derive(Debug, PartialEq, Eq)]
pub struct TargetLibrary {
    pub rlib: PathBuf,
    pub rmeta: PathBuf,
}

impl TargetLibraries {
    /// Cargo 可将每个包放在不同中间目录；逐件提供依赖搜索路径，不猜平铺 deps 布局。
    pub fn rustc_command(&self, rustc: &Path) -> Command {
        let mut command = Command::new(rustc);
        for (name, path) in [
            ("core", &self.core),
            ("compiler_builtins", &self.compiler_builtins),
        ] {
            // 新 Cargo 可将 rlib 内的元数据缩为占位；显式交付 rmeta 与 rlib 的完整文件组。
            // rustc 接受同一 --extern 名字的多个文件，不需要改写产物或关闭上游优化。
            for artifact in [&path.rmeta, &path.rlib] {
                command.arg("-L").arg(joined(
                    "dependency=",
                    artifact.parent().expect("库所在目录"),
                ));
                command
                    .arg("--extern")
                    .arg(joined(&format!("{name}="), artifact));
            }
        }
        command
    }
}

fn joined(prefix: &str, path: &Path) -> OsString {
    // OsString 拼接保留平台路径，无需转换 Unicode 或用 shell 解释参数。
    let mut argument = OsString::from(prefix);
    argument.push(path);
    argument
}

/// 用调用方的限时进程执行器构建客体库；失败及缺测不得降级为旧 rlib 的存在检查。
/// target 直接传给 Cargo；目标宽度、端序及对象格式由工具链解析。
pub fn build(
    workspace: &Path,
    rustc: &Path,
    target: &str,
    run: impl FnOnce(&mut Command) -> Output,
) -> Result<TargetLibraries, String> {
    let cargo = crate::tools::find_program("CARGO", "cargo")
        .ok_or("客体标准库需要 CARGO 或 PATH 中的 Cargo")?;
    // 原生路径操作先消除相对组件；Windows canonicalize 的扩展路径不能再拼接 ../ 字符串。
    let project = std::path::absolute(workspace.join("target").join("guest-sysroot"))
        .map_err(|error| format!("解析客体构建入口失败：{error}"))?;
    prepare(&project)?;
    let mut command = Command::new(cargo);
    command.current_dir(workspace).env("RUSTC", rustc).args([
        "build",
        "-Zbuild-std=core,compiler_builtins",
        "-Zbuild-std-features=compiler-builtins-mem",
        "--message-format=json",
        "--target",
        target,
    ]);
    command
        .arg("--manifest-path")
        .arg(project.join("Cargo.toml"));
    command.arg("--target-dir").arg(project.join("artifacts"));
    // 直接向 Cargo 交付平台原生路径，不让配置模板对扩展路径执行字符串拼接。
    // 客体仍共享独立于 IDE 宿主锁的缓存；调用方显式设置的环境覆盖保持原生优先级。
    let cache = std::env::var_os("CARGO_BUILD_BUILD_DIR").unwrap_or_else(|| {
        project
            .parent()
            .expect("客体入口所在 target 目录")
            .join("build")
            .join("guest-sysroot")
            .into_os_string()
    });
    command.env("CARGO_BUILD_BUILD_DIR", cache);
    let output = run(&mut command);
    if !output.status.success() {
        return Err(format!(
            "Cargo build-std ({target}) 失败：{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    messages::libraries(&output.stdout)
}

fn prepare(project: &Path) -> Result<(), String> {
    fs::create_dir_all(project.join("src")).map_err(|error| error.to_string())?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(project.join("prepare.lock"))
        .map_err(|error| error.to_string())?;
    // 原生文件锁只保护生成两个固定入口；构建与库发布的跨进程锁由 Cargo 自己管理。
    lock.lock().map_err(|error| error.to_string())?;
    for (path, content) in [
        (project.join("Cargo.toml"), MANIFEST.as_bytes()),
        (project.join("src/lib.rs"), b"#![no_std]\n".as_slice()),
    ] {
        match fs::read(&path) {
            Ok(previous) if previous == content => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("读取 {} 失败：{error}", path.display())),
        }
        fs::write(&path, content)
            .map_err(|error| format!("写入 {} 失败：{error}", path.display()))?;
    }
    Ok(())
}
