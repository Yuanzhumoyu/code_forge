//! 真实 stdarch LLVM 内建在普通 FnAbi 查询前展开；由独立 LLVM 调用者验收。
#![cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use object_file::{Object, ObjectSection};
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/native_fixture.rs"]
mod native_fixture;

#[test]
fn clmul_intrinsics_match_polynomials_and_llvm_at_o0_and_o2() {
    for opt in [0, 2] {
        let (directory, output) =
            native_fixture::execute("llvm-clmul", "llvm_clmul.rs", "llvm_clmul_driver.rs", opt);
        assert!(output.starts_with("clmul_checks=86016 llvm_clmul_checks="));
        assert!(output.trim().ends_with("all_clmul_controls_ok=true"));
        println!("{}: {}", directory.display(), output.trim());
    }
}

#[test]
fn sha256_intrinsics_match_scalar_and_llvm_at_o0_and_o2() {
    for opt in [0, 2] {
        let (directory, output) = native_fixture::execute(
            "llvm-sha256",
            "llvm_sha256.rs",
            "llvm_sha256_driver.rs",
            opt,
        );
        assert!(output.starts_with("sha256_checks=24576 llvm_sha_oracle="));
        assert!(output.trim().ends_with("all_sha256_controls_ok=true"));
        println!("{}: {}", directory.display(), output.trim());
    }
}

#[test]
fn carry_and_borrow_match_llvm_for_every_u8_input_at_o0_and_o2() {
    let checks = if cfg!(target_arch = "x86_64") {
        65536
    } else {
        32768
    };
    for opt in [0, 2] {
        let (directory, output) =
            native_fixture::execute("llvm-carry", "llvm_carry.rs", "llvm_carry_driver.rs", opt);
        assert_eq!(
            output.trim(),
            format!("carry_checks={checks} all_carry_controls_ok=true")
        );
        println!("{}", directory.display());
    }
}

fn checked(label: &str, command: &mut Command, directory: &Path) -> String {
    let output = command
        .env("TMP", directory)
        .env("TEMP", directory)
        .env("TMPDIR", directory)
        .output()
        .expect("启动 LLVM 内建验证工具");
    std::fs::write(directory.join(format!("{label}.stdout")), &output.stdout).unwrap();
    std::fs::write(directory.join(format!("{label}.stderr")), &output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{label}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn cpu_queries_match_independent_llvm_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let backend = root.join("target/debug").join(format!(
        "{}forge_rustc{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    ));
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    for opt in [0, 2] {
        let directory = root.join(format!(
            "target/tmp/cpu-queries/{}-{nonce}/o{opt}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let object = directory.join("cpu-queries.o");
        checked(
            "forge",
            Command::new(&rustc)
                .arg(root.join("crates/tools/forge-rustc/tests/fixtures/cpu_queries.rs"))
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
        let bytes = std::fs::read(&object).unwrap();
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        for opcode in [&[0x0f, 0xa2][..], &[0x0f, 0x01, 0xd0][..]] {
            assert!(
                file.sections()
                    .filter(|s| s.kind() == object_file::SectionKind::Text)
                    .any(|s| s
                        .data()
                        .unwrap()
                        .windows(opcode.len())
                        .any(|bytes| bytes == opcode))
            );
        }
        let executable = directory.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
        checked(
            "llvm-link",
            Command::new(&rustc)
                .arg(root.join("crates/tools/forge-rustc/tests/fixtures/cpu_queries_driver.rs"))
                .args(["--edition=2024", "-Copt-level=2", "-Dwarnings"])
                .arg(format!("-Clink-arg={}", object.display()))
                .arg("-o")
                .arg(&executable),
            &directory,
        );
        assert!(
            checked("execute", &mut Command::new(executable), &directory)
                .contains("cpu_query_checks=4736 all_cpu_queries_ok=true")
        );
        println!("{}", directory.display());
    }
}

#[test]
fn byte_shuffle_and_fast_fail_preserve_stdarch_semantics_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let backend = std::env::var_os("FORGE_DWARF_BACKEND")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.join("target/debug").join(format!(
                "{}forge_rustc{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
        });
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    for opt in [0, 2] {
        let directory = root.join(format!(
            "target/tmp/llvm-intrinsics/{}-{nonce}/o{opt}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let object = directory.join("values.o");
        checked(
            "forge",
            Command::new(&rustc)
                .arg(root.join("crates/tools/forge-rustc/tests/fixtures/llvm_byte_shuffle.rs"))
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
        let bytes = std::fs::read(&object).unwrap();
        let object_file = object_file::File::parse(bytes.as_slice()).unwrap();
        // 独立对象解码后检查真实软件中断编码，不能把 fast-fail 偷换成别的 trap。
        assert!(
            object_file
                .sections()
                .filter(|section| section.kind() == object_file::SectionKind::Text)
                .any(|section| section
                    .data()
                    .unwrap()
                    .windows(2)
                    .any(|bytes| bytes == [0xcd, 0x29]))
        );
        let executable = directory.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
        checked(
            "llvm-link",
            Command::new(&rustc)
                .arg(
                    root.join(
                        "crates/tools/forge-rustc/tests/fixtures/llvm_byte_shuffle_driver.rs",
                    ),
                )
                .args(["--edition=2024", "-Copt-level=2", "-Dwarnings"])
                .arg(format!("-Clink-arg={}", object.display()))
                .arg("-o")
                .arg(&executable),
            &directory,
        );
        assert!(
            checked("execute", &mut Command::new(executable), &directory)
                .contains("all_byte_shuffle_controls_ok=true")
        );
        let rejected = directory.join("unsupported.o");
        let output = Command::new(&rustc)
            .arg(root.join("crates/tools/forge-rustc/tests/fixtures/llvm_intrinsic_unsupported.rs"))
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "-Cpanic=abort",
                "-Dwarnings",
            ])
            .arg(format!("-Zcodegen-backend={}", backend.display()))
            .arg(format!("--emit=obj={}", rejected.display()))
            .output()
            .unwrap();
        std::fs::write(directory.join("unsupported.stderr"), &output.stderr).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{stderr}");
        assert!(
            stderr.contains("unsupported LLVM intrinsic llvm.x86.sse2.psad.bw"),
            "{stderr}"
        );
        assert!(
            !stderr.contains("compiler unexpectedly panicked"),
            "{stderr}"
        );
        assert!(!rejected.exists(), "不支持的内建不得交付部分对象");
    }
}
