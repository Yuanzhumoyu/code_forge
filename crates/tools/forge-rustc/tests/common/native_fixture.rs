//! 独立调用者夹具共用工具发现、命令日志与唯一目录，保留每次失败证据。
use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(label: &str, command: &mut Command, directory: &Path) -> String {
    let output = command
        .env("TMP", directory)
        .env("TEMP", directory)
        .env("TMPDIR", directory)
        .output()
        .expect("启动本地夹具验证");
    std::fs::write(
        directory.join(format!("{label}.command")),
        format!("{command:?}\n"),
    )
    .unwrap();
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

pub fn execute(family: &str, source: &str, driver: &str, opt: u8) -> (PathBuf, String) {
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
    let directory = root.join(format!(
        "target/tmp/{family}/{}-{nonce}/o{opt}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let fixtures = root.join("crates/tools/forge-rustc/tests/fixtures");
    let object = directory.join("values.o");
    checked(
        "forge",
        Command::new(&rustc)
            .arg(fixtures.join(source))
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
    let executable = directory.join(format!("driver{}", std::env::consts::EXE_SUFFIX));
    checked(
        "llvm-link",
        Command::new(&rustc)
            .arg(fixtures.join(driver))
            .args(["--edition=2024", "-Copt-level=2", "-Dwarnings"])
            .arg(format!("-Clink-arg={}", object.display()))
            .arg("-o")
            .arg(&executable),
        &directory,
    );
    let output = checked("execute", &mut Command::new(executable), &directory);
    (directory, output)
}
