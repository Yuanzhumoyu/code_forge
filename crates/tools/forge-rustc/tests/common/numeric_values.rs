//! LLVM 观察者核对数值语义；不通过 Forge 自编自调抵消相同的位宽错误。
#![cfg(windows)]
use std::path::Path;
use std::process::Command;

fn checked(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    // 保留观察者的实际执行计数，使门禁日志能区分链接成功与数值断言执行成功。
    print!("{}", String::from_utf8_lossy(&output.stdout));
}

pub fn run_fixture(name: &str, library: &str, probe: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/{name}/windows/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("values.rs");
        let object = dir.join("values.obj");
        let caller = dir.join("caller.rs");
        let exe = dir.join("caller.exe");
        std::fs::write(&source, library).unwrap();
        std::fs::write(
            &caller,
            format!(
                "{}\nfn main() {{ std::process::exit(probe() as i32); }}",
                probe
            ),
        )
        .unwrap();
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-Cpanic=abort",
                    "-Coverflow-checks=off",
                ])
                .arg(format!("-Copt-level={opt}"))
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .arg("--emit=obj")
                .arg(&source)
                .arg("-o")
                .arg(&object),
        );
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-Cpanic=abort", "-Copt-level=2"])
                .arg(format!("-Clink-arg={}", object.display()))
                .arg(&caller)
                .arg("-o")
                .arg(&exe),
        );
        checked(&mut Command::new(&exe));
    }
}
