//! 七类动态源码对象经 Forge、独立 LLVM 调用者与 GCC 观察器真实验收。
//! 当前调试器驱动使用 Win64；类型模型本身不依赖该宿主约定。
#![cfg(all(windows, target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(name: &str, command: &mut Command, directory: &Path) -> String {
    std::fs::write(
        directory.join(format!("{name}.command")),
        format!("{command:?}"),
    )
    .unwrap();
    let output = command.output().expect("启动动态调试验收工具");
    std::fs::write(directory.join(format!("{name}.stdout")), &output.stdout).unwrap();
    std::fs::write(directory.join(format!("{name}.stderr")), &output.stderr).unwrap();
    std::fs::write(
        directory.join(format!("{name}.status")),
        output.status.to_string(),
    )
    .unwrap();
    let log = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{name}: {command:?}: {}\n{log}",
        output.status
    );
    log
}

#[test]
fn seven_dynamic_object_scenarios_match_independent_layouts_and_debugger_views() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let tools = std::env::var_os("FORGE_DWARF_TOOLS").map(PathBuf::from);
    let tool = |name: &str| {
        tools.as_ref().map_or_else(
            || PathBuf::from(name),
            |directory| directory.join(format!("{name}.exe")),
        )
    };
    if tools.is_none()
        && ["gcc", "gdb", "objdump"].iter().any(|name| {
            Command::new(tool(name))
                .arg("--version")
                .output()
                .ok()
                .is_none_or(|output| !output.status.success())
        })
    {
        eprintln!("SKIP: dwarf_acceptance requires GCC/GDB/objdump; set FORGE_DWARF_TOOLS");
        return;
    }
    let backend = std::env::var_os("FORGE_DWARF_BACKEND")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/debug/forge_rustc.dll"));
    assert!(backend.is_file(), "build forge-rustc first");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = root.join(format!(
        "target/tmp/dwarf-acceptance/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    for name in ["gcc", "gdb", "objdump"] {
        checked(
            &format!("{name}-identity"),
            Command::new(tool(name)).arg("--version"),
            &directory,
        );
    }
    checked(
        "rustc-identity",
        Command::new("rustc").arg("-vV"),
        &directory,
    );
    let sysroot = checked(
        "rustc-sysroot",
        Command::new("rustc").args(["--print", "sysroot"]),
        &directory,
    );
    let linker =
        Path::new(sysroot.trim()).join("lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe");
    assert!(
        linker.is_file(),
        "the fixed compiler must provide its LLVM COFF linker"
    );
    checked(
        "linker-identity",
        Command::new(&linker).args(["-flavor", "link", "--version"]),
        &directory,
    );
    for opt in [0, 2] {
        let dir = directory.join(format!("o{opt}"));
        std::fs::create_dir(&dir).unwrap();
        let library = dir.join("boundary.rs");
        let caller = dir.join("caller.rs");
        let observer = dir.join("observer.c");
        let script = dir.join("check.gdb");
        let rlib = dir.join("libboundary.rlib");
        let object = dir.join("observer.obj");
        let executable = dir.join("caller.exe");
        std::fs::write(&library, include_str!("fixtures/dwarf_dynamic/boundary.rs")).unwrap();
        std::fs::write(&caller, include_str!("fixtures/dwarf_dynamic/caller.rs")).unwrap();
        std::fs::write(&observer, include_str!("fixtures/dwarf_dynamic/observer.c")).unwrap();
        std::fs::write(&script, include_str!("fixtures/dwarf_dynamic/check.gdb")).unwrap();
        // 保留未验收的非法布局探针，不能将合法七类通过外推到失效消费。
        std::fs::write(
            dir.join("unavailable.gdb"),
            include_str!("fixtures/dwarf_dynamic/unavailable.gdb"),
        )
        .unwrap();
        checked(
            "observer",
            Command::new(tool("gcc"))
                .args(["-g", "-gdwarf-5", "-O0", "-c"])
                .arg(&observer)
                .arg("-o")
                .arg(&object),
            &dir,
        );
        checked(
            "library",
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!("-Zcodegen-backend={}", backend.display()))
                .args([
                    "--edition=2024",
                    "--crate-type=rlib",
                    "--crate-name=boundary",
                    "-Cpanic=abort",
                    "-Cdebuginfo=2",
                    "-Ccodegen-units=1",
                ])
                .arg(format!("-Copt-level={opt}"))
                .arg(&library)
                .arg("-o")
                .arg(&rlib),
            &dir,
        );
        checked(
            "caller",
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-Cpanic=abort", "-Ccodegen-units=1"])
                .arg(format!("-Copt-level={opt}"))
                // LLVM COFF 链接器保留 DWARF 长段名，供 GNU 调试器读取。
                .arg(format!("-Clinker={}", linker.display()))
                .args([
                    "-Zunstable-options",
                    "-Clinker-flavor=msvc-lld",
                    "-Clink-arg=/debug:dwarf",
                ])
                .arg("--extern")
                .arg(format!("boundary={}", rlib.display()))
                .arg(format!("-Clink-arg={}", object.display()))
                .arg(&caller)
                .arg("-o")
                .arg(&executable),
            &dir,
        );
        let execution = checked("execution", &mut Command::new(&executable), &dir);
        assert!(
            execution.contains("FRESH_NATIVE_CASES_OK|7"),
            "O{opt}: {execution}"
        );
        checked(
            "object-dies",
            Command::new(tool("objdump")).arg("--dwarf=info").arg(&rlib),
            &dir,
        );
        let log = checked(
            "gdb",
            Command::new(tool("gdb"))
                .current_dir(&dir)
                .args(["-q", "-batch", "-x"])
                .arg(&script)
                .arg(&executable),
            &dir,
        );
        for case in 1..=7 {
            assert_eq!(
                log.lines()
                    .filter(|line| *line == format!("FRESH_GDB_CASE_OK|{case}"))
                    .count(),
                1,
                "O{opt}: missing or duplicate case {case}: {log}"
            );
        }
        assert!(
            log.contains("FRESH_GDB_ALL_OK|7") && log.contains("exited normally"),
            "O{opt}: {log}"
        );
        for forbidden in [
            "DWARF Error",
            "No symbol",
            "Error in sourced command",
            "incomplete type",
        ] {
            assert!(!log.contains(forbidden), "O{opt}: {log}");
        }
        let types = log
            .split("DYNAMIC_ARRAY_TYPES_BEGIN")
            .nth(1)
            .unwrap()
            .split("DYNAMIC_ARRAY_TYPES_END")
            .next()
            .unwrap();
        assert!(
            types.contains("[0]") && types.contains("[9]"),
            "O{opt}: missing empty or nine-element ZST array type: {types}"
        );
    }
    eprintln!("dwarf-acceptance: fixture={}", directory.display());
}
