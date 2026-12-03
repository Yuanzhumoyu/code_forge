//! 宿主与独立构建的真实插件交换 IR、选项及产物；不共享 Rust 内部类型布局。
#![cfg(feature = "plugins")]

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf()
}

fn checked(command: &mut Command) -> String {
    let output = command.output().expect("启动独立插件构建工具");
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn field<'a>(identity: &'a str, name: &str) -> &'a str {
    identity
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .expect("编译器身份字段")
}

fn fixture() -> PathBuf {
    let parent = root().join("target/plugin-compatibility");
    std::fs::create_dir_all(&parent).unwrap();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let runs = parent.join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    let directory = runs.join(format!("{}-{nonce}", std::process::id()));
    std::fs::create_dir(&directory).expect("独立目录不得覆盖前次构建证据");
    let host = checked(Command::new("rustc").arg("-vV"));
    // 常规门禁至少覆盖不同特性／代码生成单元构建；指定另一 rustc 后额外要求完整提交不同，
    // 不把同版本别名或默认构建误称为跨编译器证据。产物始终与实际 C 宿主相符。
    let compiler = std::env::var_os("FORGE_PLUGIN_COMPAT_RUSTC");
    let plugin = checked(
        Command::new(
            compiler
                .as_deref()
                .unwrap_or_else(|| std::ffi::OsStr::new("rustc")),
        )
        .arg("-vV"),
    );
    assert_eq!(field(&host, "host: "), field(&plugin, "host: "));
    if compiler.is_some() {
        assert_ne!(
            field(&host, "commit-hash: "),
            field(&plugin, "commit-hash: ")
        );
    }
    std::fs::write(directory.join("host-rustc.txt"), &host).unwrap();
    std::fs::write(directory.join("plugin-rustc.txt"), &plugin).unwrap();
    // 夹具源码始终来自主仓库，缓存按完整编译器身份隔离。
    // 每轮只新增日志目录，成功库复制为独立证据，避免加载期间覆盖缓存 DLL。
    use std::hash::{Hash, Hasher};
    let mut key = std::collections::hash_map::DefaultHasher::new();
    plugin.hash(&mut key);
    let cache = parent.join("cache").join(format!("{:016x}", key.finish()));
    let manifest = root().join("crates/tools/forge-plugin/tests/fixtures/demo_plugin/Cargo.toml");
    // 离线构建只认本地缓存；CI 的新 runner 缓存可能缺夹具锁定的依赖（如
    // bit-set 0.9.1，主工作区没有该版本）。先按夹具自身的锁文件预热一次，
    // 失败不回退——真正的离线构建会给出同样的缺依赖诊断。
    let _ = Command::new("cargo")
        .args(["fetch", "--locked", "--manifest-path"])
        .arg(&manifest)
        .status();
    let mut command = Command::new("cargo");
    command
        .args([
            "build",
            "--offline",
            "--locked",
            "-j",
            "1",
            "--manifest-path",
        ])
        .arg(manifest)
        .args(["--features", "compatibility-tests", "--target-dir"])
        .arg(cache.join("artifacts"))
        .args([
            "--config",
            "profile.dev.debug=0",
            "--config",
            "profile.dev.incremental=false",
            "--config",
            "profile.dev.codegen-units=16",
            "--config",
            "profile.dev.panic='unwind'",
            "--config",
        ])
        .arg(format!(
            "build.build-dir={:?}",
            cache
                .join("intermediates")
                .to_string_lossy()
                .replace('\\', "/")
        ))
        .env("CARGO_INCREMENTAL", "0")
        .env("TMP", &directory)
        .env("TEMP", &directory);
    if let Some(compiler) = compiler {
        command.env("RUSTC", compiler);
    }
    let output = command.output().expect("构建独立特性插件");
    std::fs::write(directory.join("build.stdout"), &output.stdout).unwrap();
    std::fs::write(directory.join("build.stderr"), &output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!(
        "PLUGIN-COMPAT-BUILD={}\nhost={}plugin={}",
        directory.display(),
        host,
        plugin
    );
    let name = format!(
        "{}forge_plugin_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let library = directory.join(&name);
    std::fs::copy(cache.join("artifacts/debug").join(name), &library).expect("保留独立插件产物");
    library
}

#[path = "common/plugin_compatibility.rs"]
mod compatibility;

#[test]
fn independent_feature_and_compiler_build_preserves_protocol_and_execution() {
    compatibility::verify(&fixture());
}
