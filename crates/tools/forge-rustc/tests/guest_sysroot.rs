//! 用真实 Cargo 构建核对共享缓存、配置失效及 32 位大小端；不以窄指针模型冒充工具链证据。

use forge_test_model::sysroot::{self, TargetLibraries};
use object_file::{Architecture, Object};
use std::fs;
use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

struct Builds {
    output: PathBuf,
    rustc: PathBuf,
}

impl Builds {
    fn new() -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self {
            output: workspace()
                .join("target/tmp/guest-sysroot-contract")
                .join(format!("{}-{stamp}", std::process::id())),
            rustc: forge_test_model::tools::find_program("RUSTC", "rustc").expect("测试编译器"),
        }
    }

    fn build(&self, target: &str, label: &str, level: &str) -> Result<TargetLibraries, String> {
        let directory = self.output.join(label);
        fs::create_dir_all(&directory).unwrap();
        sysroot::build(&workspace(), &self.rustc, target, |command| {
            // 使用子进程环境隔离配置变化，不修改并行测试或开发终端的全局环境。
            command.env("CARGO_PROFILE_DEV_OPT_LEVEL", level);
            fs::write(directory.join("command.txt"), format!("{command:?}\n")).unwrap();
            let result = command.output().expect("运行 Cargo build-std");
            fs::write(directory.join("stdout.jsonl"), &result.stdout).unwrap();
            fs::write(directory.join("stderr.txt"), &result.stderr).unwrap();
            result
        })
    }

    fn compile(&self, target: &str, libraries: &TargetLibraries) -> PathBuf {
        let source = self.output.join(format!("{target}.rs"));
        let object = self.output.join(format!("{target}.o"));
        fs::write(&source, "#![no_std]\n#[unsafe(no_mangle)] pub fn probe(v: u32) -> u32 { core::cmp::max(v, 1) }\n").unwrap();
        let mut command = libraries.rustc_command(&self.rustc);
        command
            .args([
                "--target",
                target,
                "--crate-name=guest_metadata_probe",
                "--edition=2024",
                "--crate-type=lib",
                "--emit=obj",
                "-Cpanic=abort",
            ])
            .arg(&source)
            .arg("-o")
            .arg(&object);
        let output = command.output().unwrap();
        fs::write(
            self.output.join(format!("{target}-compile-stderr.txt")),
            &output.stderr,
        )
        .unwrap();
        assert!(
            output.status.success(),
            "{:?}\n{}",
            command,
            String::from_utf8_lossy(&output.stderr)
        );
        object
    }
}

fn assert_objects(path: &Path, architecture: Architecture, little: bool) {
    let bytes = fs::read(path).unwrap();
    let archive = object_file::read::archive::ArchiveFile::parse(bytes.as_slice()).unwrap();
    let mut objects = 0;
    for member in archive.members() {
        let data = member.unwrap().data(bytes.as_slice()).unwrap();
        // rlib 同时包含 rustc 元数据；只对真实对象成员核对机器架构与端序。
        if let Ok(file) = object_file::File::parse(data) {
            assert_eq!(file.architecture(), architecture, "{}", path.display());
            assert_eq!(file.is_little_endian(), little, "{}", path.display());
            assert!(!file.is_64(), "32 位工具链必须交付 32 位对象");
            objects += 1;
        }
    }
    assert!(objects > 0, "rlib 不含可独立解析的对象：{}", path.display());
}

#[test]
fn cargo_guest_libraries_preserve_32_bit_targets_and_byte_order() {
    let builds = Builds::new();
    for (target, architecture, little) in [
        ("riscv32imac-unknown-none-elf", Architecture::Riscv32, true),
        ("powerpc-unknown-linux-gnu", Architecture::PowerPc, false),
    ] {
        let libraries = builds.build(target, target, "2").expect("构建 32 位客体库");
        assert_objects(&libraries.core.rlib, architecture, little);
        assert_objects(&libraries.compiler_builtins.rlib, architecture, little);
        // 实际消费元数据及机器码文件组；只有 rlib 对象可解析不足以证明 rustc 可消费。
        let object = builds.compile(target, &libraries);
        let bytes = fs::read(object).unwrap();
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.architecture(), architecture);
        assert_eq!(file.is_little_endian(), little);
        assert!(!file.is_64());
    }
}

#[test]
fn cargo_guest_libraries_reuse_only_matching_build_configuration() {
    let builds = Builds::new();
    let target = "aarch64-unknown-none";
    let initial = builds.build(target, "initial", "2").unwrap();
    let cached = builds.build(target, "cached", "2").unwrap();
    assert!(cached.fresh, "相同配置必须复用 Cargo 缓存");
    assert_eq!(initial.core, cached.core);
    assert_eq!(initial.compiler_builtins, cached.compiler_builtins);
    builds.compile(target, &cached);
    let changed = builds.build(target, "changed", "1").unwrap();
    assert_ne!(
        initial.core, changed.core,
        "profile 变化必须选择另一构建身份"
    );
    assert_ne!(initial.compiler_builtins, changed.compiler_builtins);
    let restored = builds.build(target, "restored", "2").unwrap();
    assert!(restored.fresh);
    assert_eq!(initial.core, restored.core);
    // 目标错误必须报告构建失败，不能返回先前成功的同名库。
    assert!(
        builds
            .build("forge-invalid-guest-target", "invalid-target", "2")
            .is_err()
    );
    println!("客体缓存证据：{}", builds.output.display());
}
