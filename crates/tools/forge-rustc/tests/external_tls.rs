//! LLVM 定义者、Forge 消费者和独立观察者混链，验证 Rust 外部 TLS 的真实共享身份。
#![cfg(windows)]
use std::path::Path;
use std::process::Command;

fn checked(command: &mut Command) -> String {
    let output = command.output().unwrap();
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
fn external_tls_shims_share_instances_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let fixtures = root.join("crates/tools/forge-rustc/tests/fixtures");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    for opt in [0, 2] {
        let directory = root.join(format!("target/rust-external-tls/o{opt}"));
        std::fs::create_dir_all(&directory).unwrap();
        let provider = directory.join("libexternal_tls_provider.rlib");
        let object = directory.join("consumer.obj");
        let executable = directory.join("driver.exe");
        let dependency = format!("external_tls_provider={}", provider.display());
        checked(
            Command::new(&rustc)
                .current_dir(&directory)
                .arg(fixtures.join("external_tls_provider.rs"))
                .args([
                    "--crate-type=rlib",
                    "--crate-name=external_tls_provider",
                    "--edition=2024",
                    "-Cpanic=abort",
                    "-Copt-level=2",
                    "-Dwarnings",
                ])
                .arg("-o")
                .arg(&provider),
        );
        checked(
            Command::new(&rustc)
                .current_dir(&directory)
                .arg(fixtures.join("external_tls_consumer.rs"))
                .args([
                    "--crate-type=lib",
                    "--edition=2024",
                    "-Cpanic=abort",
                    "-Dwarnings",
                ])
                .arg(format!("-Copt-level={opt}"))
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .arg("--extern")
                .arg(&dependency)
                .arg(format!("--emit=obj={}", object.display())),
        );
        checked(
            Command::new(&rustc)
                .current_dir(&directory)
                .arg(fixtures.join("external_tls_driver.rs"))
                .args([
                    "--test",
                    "--edition=2024",
                    "-Cpanic=abort",
                    "-Zpanic-abort-tests",
                    "-Copt-level=2",
                    "-Dwarnings",
                ])
                .arg("--extern")
                .arg(&dependency)
                .arg(format!("-Clink-arg={}", object.display()))
                .arg("-o")
                .arg(&executable),
        );
        let output = checked(Command::new(executable).arg("--test-threads=1"));
        assert!(output.contains(
            "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
        ));
    }
}
