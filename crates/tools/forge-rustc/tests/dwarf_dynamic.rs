//! Actual O0/O2 debugger queries for independent dynamic instance views.
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(name: &str, command: &mut Command, directory: &Path) -> String {
    let output = command.output().unwrap();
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
fn independent_dynamic_instances_survive_type_sharing_in_the_debugger() {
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
        && ["gcc", "gdb"].iter().any(|name| {
            Command::new(tool(name))
                .arg("--version")
                .output()
                .ok()
                .is_none_or(|output| !output.status.success())
        })
    {
        eprintln!("SKIP: dwarf_dynamic requires GCC and GDB; set FORGE_DWARF_TOOLS");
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
        "target/tmp/dwarf-dynamic/{}-{nonce}",
        std::process::id()
    ));
    for opt in [0, 2] {
        let dir = directory.join(format!("o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("dynamic.rs");
        let object = dir.join("dynamic.obj");
        let driver = dir.join("driver.c");
        let executable = dir.join("probe.exe");
        let script = dir.join("check.gdb");
        std::fs::write(&source, LIBRARY).unwrap();
        std::fs::write(&driver, DRIVER).unwrap();
        std::fs::write(&script, GDB).unwrap();
        checked(
            "rustc",
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!("-Zcodegen-backend={}", backend.display()))
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-Cpanic=abort",
                    "-Cdebuginfo=2",
                    "-Ccodegen-units=1",
                    "-Cdebug-assertions=off",
                ])
                .arg(format!("-Copt-level={opt}"))
                .arg(format!("--emit=obj={}", object.display()))
                .arg(&source),
            &dir,
        );
        checked(
            "gcc",
            Command::new(tool("gcc"))
                .args(["-g", "-gdwarf-5", "-O0"])
                .arg(&driver)
                .arg(&object)
                .arg("-o")
                .arg(&executable),
            &dir,
        );
        checked("execution", &mut Command::new(&executable), &dir);
        let log = checked(
            "gdb",
            Command::new(tool("gdb"))
                .current_dir(&dir)
                .args(["-q", "-batch", "-x"])
                .arg(&script)
                .arg(&executable),
            &dir,
        );
        assert!(
            log.contains("DYNAMIC_INSTANCES_OK") && log.contains("exited normally"),
            "O{opt}: {log}"
        );
        for forbidden in ["DWARF Error", "No symbol", "Error in sourced command"] {
            assert!(!log.contains(forbidden), "O{opt}: {log}");
        }
    }
    eprintln!("dwarf-dynamic: fixture={}", directory.display());
}

const LIBRARY: &str = r#"#![no_std]
#[repr(C)] struct Pair<'a> { first: &'a [u32], second: &'a [u32] }
unsafe extern "C" { fn observe_dynamic(pair: *const u8, array: *const u8, chain: *const u8); }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynamic_views(data: *const u32) -> u32 {
    let left = unsafe { core::slice::from_raw_parts(data, 2) };
    let right = unsafe { core::slice::from_raw_parts(data.add(2), 3) };
    let pair = Pair { first: left, second: right };
    let array = [left, right];
    let chain = &left;
    unsafe { observe_dynamic(&pair as *const _ as *const u8, &array as *const _ as *const u8, &chain as *const _ as *const u8); }
    unsafe { pair.first.as_ptr().read() + pair.second.as_ptr().read()
        + (*array.as_ptr()).as_ptr().read() + (*array.as_ptr().add(1)).as_ptr().read() + chain.as_ptr().read() }
}
"#;

const DRIVER: &str = r#"
#include <stdint.h>
uint32_t dynamic_views(const uint32_t *);
void observe_dynamic(const void *pair, const void *array, const void *chain) { (void)pair; (void)array; (void)chain; }
int main(void) { const uint32_t data[5] = {7, 11, 19, 23, 31}; return dynamic_views(data) != 59; }
"#;

const GDB: &str = r#"
set pagination off
set confirm off
set charset UTF-8
break observe_dynamic
run
up
info locals
set language c
print pair
print array
print chain
print *pair.first.data_ptr
print *pair.second.data_ptr
print *array[0].data_ptr
print *array[1].data_ptr
set language rust
print pair.first
print pair.second
print array[0]
print array[1]
print *chain
print pair.first[0]
print pair.first[1]
print pair.second[0]
print pair.second[1]
print pair.second[2]
print array[0][0]
print array[0][1]
print array[1][0]
print array[1][1]
print array[1][2]
if pair.first[0] != 7 || pair.first[1] != 11 || pair.second[0] != 19 || pair.second[1] != 23 || pair.second[2] != 31
  quit 21
end
if array[0][0] != 7 || array[0][1] != 11 || array[1][0] != 19 || array[1][1] != 23 || array[1][2] != 31
  quit 22
end
if (*chain)[0] != 7 || (*chain)[1] != 11
  quit 23
end
printf "DYNAMIC_INSTANCES_OK\n"
continue
"#;
