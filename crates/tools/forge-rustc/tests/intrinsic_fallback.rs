//! 上游后备函数体的FnAbi、按需编译和真实链接由独立LLVM调用者在O0/O2验收。
use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(label: &str, command: &mut Command, directory: &Path) -> String {
    let output = command.output().unwrap();
    std::fs::write(directory.join(format!("{label}.stdout")), &output.stdout).unwrap();
    std::fs::write(directory.join(format!("{label}.stderr")), &output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn intrinsic_fallback_bodies_match_llvm_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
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
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = root.join(format!(
        "target/tmp/intrinsic-fallback/{}-{nonce}",
        std::process::id()
    ));
    println!("{}", base.display());
    for (mode, force) in [("normal", false), ("forced", true)] {
        for opt in [0, 2] {
            let directory = base.join(format!("{mode}-o{opt}"));
            std::fs::create_dir_all(&directory).unwrap();
            let object = directory.join("math.o");
            let mut forge = Command::new(&rustc);
            forge
                .arg(root.join("crates/tools/forge-rustc/tests/fixtures/intrinsic_fallback.rs"))
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-Cpanic=abort",
                    "-Dwarnings",
                ])
                .arg(format!("-Copt-level={opt}"))
                .arg(format!("-Zcodegen-backend={}", backend.display()))
                .arg(format!("--emit=obj={}", object.display()));
            if force {
                forge.arg("-Zforce-intrinsic-fallback");
            }
            checked("forge", &mut forge, &directory);
            let reference = directory.join("reference.o");
            checked(
                "llvm-reference",
                Command::new(&rustc)
                    .arg(root.join("crates/tools/forge-rustc/tests/fixtures/intrinsic_fallback.rs"))
                    .args([
                        "--edition=2024",
                        "--crate-type=lib",
                        "--crate-name=fallback_reference",
                        "--cfg=llvm_reference",
                        "-Cpanic=abort",
                        "-Zforce-intrinsic-fallback",
                        "-Dwarnings",
                    ])
                    .arg(format!("-Copt-level={opt}"))
                    .arg(format!("--emit=obj={}", reference.display())),
                &directory,
            );
            let executable = directory.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
            checked(
                "llvm-link",
                Command::new(&rustc)
                    .arg(root.join(
                        "crates/tools/forge-rustc/tests/fixtures/intrinsic_fallback_driver.rs",
                    ))
                    .args([
                        "--edition=2024",
                        "--test",
                        "-Cpanic=abort",
                        "-Zpanic-abort-tests",
                        "-Copt-level=2",
                        "-Dwarnings",
                    ])
                    .arg(format!("-Clink-arg={}", object.display()))
                    .arg(format!("-Clink-arg={}", reference.display()))
                    .arg("-o")
                    .arg(&executable),
                &directory,
            );
            let log = checked(
                "execute",
                Command::new(&executable).arg("--test-threads=1"),
                &directory,
            );
            assert!(log.contains(
                "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
            ));
        }
    }
    let fixture = root.join("crates/tools/forge-rustc/tests/fixtures/intrinsic_without_body.rs");
    // LLVM 编译证明夹具是合法源程序；Forge 的无后备内建必须明确失败且不发布对象。
    checked(
        "without-body-llvm",
        Command::new(&rustc)
            .arg(&fixture)
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "-Cpanic=abort",
                "-Dwarnings",
            ])
            .arg(format!(
                "--emit=obj={}",
                base.join("without-body-llvm.o").display()
            )),
        &base,
    );
    for force in [false, true] {
        let label = format!("without-body-{force}");
        let object = base.join(format!("{label}.o"));
        let mut command = Command::new(&rustc);
        command
            .arg(&fixture)
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "-Cpanic=abort",
                "-Dwarnings",
            ])
            .arg(format!("-Zcodegen-backend={}", backend.display()))
            .arg(format!("--emit=obj={}", object.display()));
        if force {
            command.arg("-Zforce-intrinsic-fallback");
        }
        let output = command.output().unwrap();
        std::fs::write(base.join(format!("{label}.stdout")), &output.stdout).unwrap();
        std::fs::write(base.join(format!("{label}.stderr")), &output.stderr).unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{error}");
        assert!(
            error.contains("unsupported intrinsic: breakpoint"),
            "{error}"
        );
        assert!(!object.exists(), "无后备内建不能发布部分对象");
    }
}
