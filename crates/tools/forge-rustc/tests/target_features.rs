//! rustc 的目标配置查询不生成机器码，可在同一宿主验证 32/64 位请求的隔离。
//! 此测试不代表 i686 已有 Forge 指令选择或完整 ABI 执行支持。
use std::path::{Path, PathBuf};
use std::process::Command;

fn backend() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target/debug")
        .join(format!(
            "{}forge_rustc{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ))
}

#[test]
fn target_configuration_uses_requested_architecture_and_explicit_features() {
    let dll = backend();
    assert!(dll.is_file(), "build forge-rustc first");
    // 启用／禁用顺序用可选扩展验证；SSE2 属于这些 Rust 目标的硬浮点 ABI 基线。
    // 禁用必需特性的请求由下面的负例单独核对，不能要求 rustc 接受无效 ABI。
    for (target, width, feature) in [
        ("i686-unknown-linux-gnu", "32", "sse4.1"),
        ("x86_64-unknown-linux-gnu", "64", "sse4.1"),
        ("aarch64-unknown-none", "64", "lse"),
    ] {
        for enabled in [true, false] {
            let requested = if enabled {
                format!("+{feature}")
            } else {
                format!("+{feature},-{feature}")
            };
            let output = Command::new("rustc")
                .arg(format!("-Zcodegen-backend={}", dll.display()))
                .arg(format!("--target={target}"))
                .arg(format!("-Ctarget-feature={requested}"))
                .arg("--print=cfg")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{target}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let cfg = String::from_utf8_lossy(&output.stdout);
            assert!(
                cfg.lines()
                    .any(|line| line == format!("target_pointer_width={width:?}"))
            );
            assert_eq!(
                cfg.lines()
                    .any(|line| line == format!("target_feature={feature:?}")),
                enabled,
                "{target}: {cfg}"
            );
        }
    }
    // 同一目标请求既要保留可选特性的最后一次设置，也必须诊断破坏 ABI 的设置。
    // 上游对部分历史目标仍发过渡期告警；以独立 LLVM 查询核对诊断和退出状态，
    // 不按目标名字推断告警是否已升级为错误，也不能悄悄恢复被显式禁用的特性。
    for target in ["i686-unknown-linux-gnu", "x86_64-unknown-linux-gnu"] {
        let query = |backend: Option<&Path>| {
            let mut command = Command::new("rustc");
            command
                .arg(format!("--target={target}"))
                .args(["-Ctarget-feature=+sse2,-sse2", "--print=cfg"]);
            if let Some(backend) = backend {
                command.arg(format!("-Zcodegen-backend={}", backend.display()));
            }
            command.output().unwrap()
        };
        let llvm = query(None);
        let forge = query(Some(&dll));
        for (implementation, output) in [("LLVM", &llvm), ("Forge", &forge)] {
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            assert!(
                diagnostic.contains("target feature `sse2` must be enabled"),
                "{implementation}/{target}: {diagnostic}"
            );
            assert!(
                !String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .any(|line| line == "target_feature=\"sse2\""),
                "{implementation}/{target}: explicitly disabled SSE2 was restored"
            );
        }
        assert_eq!(forge.status.code(), llvm.status.code(), "{target}");
    }
    // 没有 CPU 型号数据库时必须明确拒绝，不能根据宿主 native 补出交叉目标的能力。
    for cpu in ["native", "unrecognized-cpu"] {
        let output = Command::new("rustc")
            .arg(format!("-Zcodegen-backend={}", dll.display()))
            .args(["--target=aarch64-unknown-none", "--print=cfg"])
            .arg(format!("-Ctarget-cpu={cpu}"))
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported target CPU"));
    }
}
