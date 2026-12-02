//! 析构在 LLVM/Forge 双向边界核对，不依赖两个相同的错误互相抵消。
#![cfg(windows)]
use std::path::Path;
use std::process::Command;

const LIBRARY: &str = include_str!("drop_boundary/library.rs");
const PROBE: &str = include_str!("drop_boundary/probe.rs");

fn checked(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn drop_preserves_metadata_order_and_optional_vtable_entry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let backend = format!(
        "-Zcodegen-backend={}",
        root.join("target/debug/forge_rustc.dll").display()
    );
    for forge_library in [false, true] {
        for opt in [0, 2] {
            let dir = root.join(format!(
                "target/drop-boundary/windows/lib-{forge_library}-o{opt}"
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let library = dir.join("boundary.rs");
            let caller = dir.join("caller.rs");
            let rlib = dir.join("libboundary.rlib");
            let exe = dir.join("caller.exe");
            std::fs::write(&library, LIBRARY).unwrap();
            std::fs::write(
                &caller,
                format!("{PROBE}\nfn main() {{ std::process::exit(probe() as i32); }}"),
            )
            .unwrap();
            let options = ["--edition=2024", "-Cpanic=abort", "-Ccodegen-units=1"];
            let mut lib = Command::new("rustc");
            lib.current_dir(&dir)
                .args(options)
                .arg(format!("-Copt-level={opt}"))
                .args(["--crate-type=rlib", "--crate-name=boundary"]);
            if forge_library {
                lib.arg(&backend);
            }
            checked(lib.arg(&library).arg("-o").arg(&rlib));
            let mut main = Command::new("rustc");
            main.current_dir(&dir)
                .args(options)
                .arg(format!("-Copt-level={opt}"))
                .arg("--extern")
                .arg(format!("boundary={}", rlib.display()));
            if !forge_library {
                main.arg(&backend);
            }
            checked(main.arg(&caller).arg("-o").arg(&exe));
            checked(&mut Command::new(&exe));
        }
    }
}
