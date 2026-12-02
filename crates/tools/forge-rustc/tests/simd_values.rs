//! SIMD 源语义由独立 LLVM 调用者逐 lane 验收，目标 ABI 只交换指针和标量。
use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(label: &str, command: &mut Command, directory: &Path) -> String {
    let output = command.output().unwrap();
    std::fs::write(directory.join(format!("{label}.stdout")), &output.stdout).unwrap();
    std::fs::write(directory.join(format!("{label}.stderr")), &output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn simd_lanes_match_scalar_semantics_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let backend = std::env::var_os("FORGE_DWARF_BACKEND")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.join("target/debug").join(format!(
                "{}forge_rustc{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
        });
    // 每轮只隔离生成产物与日志；源夹具来自主仓库，并使用当前宿主的工具与文件命名。
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = root.join(format!(
        "target/rust-simd-values/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&base).unwrap();
    println!("{}", base.display());
    let fixtures = root.join("crates/tools/forge-rustc/tests/fixtures");
    let numeric_tests = if cfg!(target_arch = "aarch64") { 8 } else { 3 };
    for (stem, oracle, tests) in [
        ("simd_values", "simd_driver", 24),
        ("simd_numeric", "simd_numeric_driver", numeric_tests),
    ] {
        let source = fixtures.join(format!("{stem}.rs"));
        let driver = fixtures.join(format!("{oracle}.rs"));
        for opt in [0, 2] {
            let directory = if stem == "simd_values" {
                base.join(format!("o{opt}"))
            } else {
                base.join(format!("{stem}-o{opt}"))
            };
            std::fs::create_dir_all(&directory).unwrap();
            let object = directory.join("values.o");
            let executable = directory.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
            checked(
                "forge",
                Command::new(&rustc)
                    .current_dir(&directory)
                    .arg(source.clone())
                    .args([
                        "--edition=2024",
                        "--crate-type=lib",
                        "-Cpanic=abort",
                        "-Dwarnings",
                    ])
                    .arg(format!("-Copt-level={opt}"))
                    .arg(format!("-Zcodegen-backend={}", backend.display()))
                    .arg(format!("--emit=obj={}", object.display())),
                &directory,
            );
            checked(
                "llvm-link",
                Command::new(&rustc)
                    .current_dir(&directory)
                    .arg(driver.clone())
                    .args([
                        "--edition=2024",
                        "--test",
                        "-Cpanic=abort",
                        "-Zpanic-abort-tests",
                        "-Copt-level=2",
                        "-Dwarnings",
                    ])
                    .arg(format!("-Clink-arg={}", object.display()))
                    .arg("-o")
                    .arg(&executable),
                &directory,
            );
            let log = checked(
                "execute",
                Command::new(executable).arg("--test-threads=1"),
                &directory,
            );
            assert!(log.contains(&format!("test result: ok. {tests} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")), "{log}");
        }
    }

    for (fixture, config, expected) in [
        (
            "simd_invalid_cast.rs",
            None,
            &[(
                "SIMD cast requires equal lane counts and numeric elements",
                1,
            )][..],
        ),
        (
            "simd_invalid_shift.rs",
            None,
            &[("SIMD bitwise and shift operands require integer lanes", 2)][..],
        ),
        (
            "simd_invalid_bitmask.rs",
            None,
            &[
                (
                    "SIMD bitmask result must be a matching unsigned integer or byte array",
                    2,
                ),
                ("SIMD bitmask requires integer lanes", 1),
                (
                    "SIMD mask reduction requires integer lanes and a bool result",
                    2,
                ),
            ][..],
        ),
        (
            "simd_invalid_lane.rs",
            None,
            &[
                ("simd_extract index 4 outside 0..4", 1),
                ("simd_insert index 4294967295 outside 0..4", 1),
            ][..],
        ),
        (
            "simd_invalid_lane.rs",
            Some("dynamic_index"),
            &[(
                "2nd argument of `simd_extract` is required to be a `const` item",
                1,
            )][..],
        ),
    ] {
        let label = format!("{fixture}-{}", config.unwrap_or("static"));
        let object = base.join(format!("{label}.o"));
        assert!(!object.exists());
        let mut command = Command::new(&rustc);
        command
            .arg(
                root.join("crates/tools/forge-rustc/tests/fixtures")
                    .join(fixture),
            )
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "-Cpanic=abort",
                "-Dwarnings",
            ])
            .arg(format!("-Zcodegen-backend={}", backend.display()))
            .arg(format!("--emit=obj={}", object.display()));
        if let Some(config) = config {
            command.arg(format!("--cfg={config}"));
        }
        let output = command.output().unwrap();
        std::fs::write(base.join(format!("{label}.stdout")), &output.stdout).unwrap();
        std::fs::write(base.join(format!("{label}.stderr")), &output.stderr).unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{error}");
        for (message, count) in expected {
            assert_eq!(error.matches(*message).count(), *count, "{error}");
        }
        assert!(!object.exists(), "非法内建不得发布部分对象");
    }
}
