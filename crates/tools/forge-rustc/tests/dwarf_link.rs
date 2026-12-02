//! 两个独立 Forge CU 与一个 GCC CU 真实链接，验证段引用、类型、行号、变量和展开。
//! FORGE_DWARF_TOOLS 可指向含 gcc/gdb 的目录；没有外部工具时明确报告未执行。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(command: &mut Command) -> String {
    let out = command.output().unwrap();
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{command:?}: {}\n{log}", out.status);
    log
}

fn tool(name: &str) -> Option<PathBuf> {
    let explicit = std::env::var_os("FORGE_DWARF_TOOLS");
    let path = explicit.clone().map(PathBuf::from).map_or_else(
        || PathBuf::from(name),
        |dir| dir.join(format!("{name}.exe")),
    );
    if explicit.is_some() {
        checked(Command::new(&path).arg("--version"));
        Some(path)
    } else {
        Command::new(&path)
            .arg("--version")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|_| path)
    }
}

fn backend(root: &Path) -> PathBuf {
    let dll = std::env::var_os("FORGE_DWARF_BACKEND")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/debug/forge_rustc.dll"));
    assert!(dll.is_file(), "build forge-rustc first: {}", dll.display());
    dll
}

#[test]
fn independent_cus_link_and_debug_with_their_own_sections() {
    let (Some(gcc), Some(gdb)) = (tool("gcc"), tool("gdb")) else {
        eprintln!("SKIP: dwarf_link requires gcc and gdb; set FORGE_DWARF_TOOLS");
        return;
    };
    // GNU Windows 工具不接受 Rust canonicalize 生成的扩展路径前缀。
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_path_buf();
    let dll = backend(&root);
    for opt in [0, 2] {
        let dir = root.join(format!("target/dwarf-link/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut inputs = Vec::new();
        for (name, source) in [("alpha", ALPHA), ("beta", BETA)] {
            let src = dir.join(format!("{name}.rs"));
            let obj = dir.join(format!("{name}.obj"));
            std::fs::write(&src, source).unwrap();
            checked(
                Command::new("rustc")
                    .current_dir(&dir)
                    .arg(format!("-Zcodegen-backend={}", dll.display()))
                    .args([
                        "--edition=2024",
                        "--crate-type=lib",
                        "-C",
                        "panic=abort",
                        "-C",
                        "debuginfo=2",
                        "-C",
                        &format!("opt-level={opt}"),
                    ])
                    .arg(format!("--emit=obj={}", obj.display()))
                    .arg(&src),
            );
            inputs.push(obj);
        }
        let c = dir.join("driver.c");
        let c_obj = dir.join("driver.obj");
        std::fs::write(&c, DRIVER).unwrap();
        checked(
            Command::new(&gcc)
                .args(["-g", "-gdwarf-5", "-O0", "-c"])
                .arg(&c)
                .arg("-o")
                .arg(&c_obj),
        );
        let script = dir.join("check.gdb");
        std::fs::write(&script, GDB).unwrap();
        // GCC 对象在前，使 Forge 段基址非零；合成后的两个 Forge CU 顺序反转，
        // 不能依赖碰巧存在的首个 abbrev、字符串池或 CIE。
        let config = code_forge::forge_object::TargetConfig::new(
            code_forge::forge_object::target::BinaryFormat::Coff,
            code_forge::forge_object::target::Architecture::X86_64,
            code_forge::forge_object::target::Endianness::Little,
        )
        .unwrap();
        let bytes: Vec<_> = inputs
            .iter()
            .rev()
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        let composed = code_forge::forge_object::compose_objects(
            &config,
            &bytes.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        )
        .unwrap();
        let combined = dir.join("combined.obj");
        std::fs::write(&combined, composed).unwrap();
        for (kind, objects) in [("direct", inputs.clone()), ("composed", vec![combined])] {
            let exe = dir.join(format!("{kind}.exe"));
            checked(
                Command::new(&gcc)
                    .arg(&c_obj)
                    .args(&objects)
                    .arg("-o")
                    .arg(&exe),
            );
            checked(&mut Command::new(&exe));
            let log = checked(
                Command::new(&gdb)
                    .current_dir(&dir)
                    .args(["-q", "-batch", "-x"])
                    .arg(&script)
                    .arg(&exe),
            );
            std::fs::write(dir.join(format!("{kind}-gdb.log")), &log).unwrap();
            for forbidden in [
                "DWARF Error",
                "duplicate debug_info_offset",
                "No symbol",
                "Error in sourced command",
            ] {
                assert!(!log.contains(forbidden), "{kind}/O{opt}: {log}");
            }
            for marker in [
                "ALPHA_OK",
                "BETA_OK",
                "GCC_OK",
                "alpha.rs",
                "beta.rs",
                "exited normally",
            ] {
                assert!(
                    log.contains(marker),
                    "missing {marker}, {kind}/O{opt}: {log}"
                );
            }
            // 在已恢复 FP、尚未执行 ret 的位置仍应能找到调用者；旧扫描器会
            // 继续把调用者 FP 当成本帧基址，这个检查不能由函数体断点替代。
            let epilogue_script = dir.join("epilogue.gdb");
            let disassembly = checked(
                Command::new(&gdb)
                    .args([
                        "-q",
                        "-batch",
                        "-ex",
                        "set charset UTF-8",
                        "-ex",
                        "disassemble alpha",
                    ])
                    .arg(&exe),
            );
            let returns: Vec<_> = disassembly
                .lines()
                .filter(|line| line.contains("\tret"))
                .map(|line| {
                    line.split_once("<+")
                        .unwrap()
                        .1
                        .split_once('>')
                        .unwrap()
                        .0
                        .parse::<u64>()
                        .unwrap()
                })
                .collect();
            assert_eq!(
                returns.len(),
                1,
                "fixture must have one return: {disassembly}"
            );
            std::fs::write(
                &epilogue_script,
                GDB_EPILOGUE.replace("@RET_OFFSET@", &returns[0].to_string()),
            )
            .unwrap();
            let log = checked(
                Command::new(&gdb)
                    .current_dir(&dir)
                    .args(["-q", "-batch", "-x"])
                    .arg(&epilogue_script)
                    .arg(&exe),
            );
            std::fs::write(dir.join(format!("{kind}-epilogue-gdb.log")), &log).unwrap();
            assert!(
                log.contains("EPILOGUE_OK") && log.contains("#1") && log.contains("main"),
                "{kind}/O{opt}: {log}"
            );
            assert!(
                !log.contains("Backtrace stopped") && !log.contains("Error in sourced command"),
                "{log}"
            );
        }
    }
}

const ALPHA: &str = r#"#![no_std]
#[repr(C, align(64))] pub struct Alpha { pub first: u32, pub last: u32 }
unsafe extern "C" { fn observe_alpha(p: *mut Alpha); }
#[unsafe(no_mangle)] pub extern "C" fn alpha() -> u32 {
    let mut local_a = Alpha { first: 11, last: 12 };
    unsafe { observe_alpha(&mut local_a) };
    local_a.first
}
"#;

#[test]
fn unsized_parameter_debug_location_is_the_original_object() {
    let (Some(gcc), Some(gdb)) = (tool("gcc"), tool("gdb")) else {
        eprintln!("SKIP: dwarf_link requires gcc and gdb; set FORGE_DWARF_TOOLS");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = root.join(format!(
        "target/tmp/dwarf-unsized/{}-{nonce}",
        std::process::id()
    ));
    let dll = backend(root);
    for opt in [0, 2] {
        let dir = directory.join(format!("o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("boundary.rs");
        let object = dir.join("boundary.obj");
        let driver = dir.join("driver.c");
        let executable = dir.join("probe.exe");
        let script = dir.join("check.gdb");
        std::fs::write(&source, UNSIZED_LIBRARY).unwrap();
        std::fs::write(&driver, UNSIZED_DRIVER).unwrap();
        std::fs::write(&script, UNSIZED_GDB).unwrap();
        let check = |name: &str, command: &mut Command| {
            let output = command.output().unwrap();
            std::fs::write(dir.join(format!("{name}.stdout")), &output.stdout).unwrap();
            std::fs::write(dir.join(format!("{name}.stderr")), &output.stderr).unwrap();
            std::fs::write(
                dir.join(format!("{name}.status")),
                output.status.to_string(),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{command:?}: {}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr)
        };
        check(
            "rustc",
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!("-Zcodegen-backend={}", dll.display()))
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
        );
        check(
            "gcc",
            Command::new(&gcc)
                .args(["-g", "-gdwarf-5", "-O0"])
                .arg(&driver)
                .arg(&object)
                .arg("-o")
                .arg(&executable),
        );
        check("execution", &mut Command::new(&executable));
        let log = check(
            "gdb",
            Command::new(&gdb)
                .current_dir(&dir)
                .args(["-q", "-batch", "-x"])
                .arg(&script)
                .arg(&executable),
        );
        assert!(
            log.contains("UNSIZED_LOCATION_OK") && log.contains("exited normally"),
            "O{opt}: {log}"
        );
        for forbidden in ["DWARF Error", "No symbol", "Error in sourced command"] {
            assert!(!log.contains(forbidden), "O{opt}: {log}");
        }
    }
    eprintln!("dwarf-unsized: fixture={}", directory.display());
}

const UNSIZED_LIBRARY: &str = r#"#![no_std]
#![feature(unsized_fn_params)]
#![allow(internal_features)]
#[repr(C)] pub struct Tail<T: ?Sized> { pub tag: u16, pub tail: T }
unsafe extern "C" { fn observe_unsized(p: *const u8); }
#[unsafe(no_mangle)]
#[inline(never)]
pub fn consume_unsized(value: Tail<[u32]>) -> u32 {
    unsafe { observe_unsized(&value as *const Tail<[u32]> as *const u8); }
    // 独立 C 夹具保证长度至少为二，避免给无 Rust 运行时的对象引入 panic 依赖。
    let second = unsafe { value.tail.as_ptr().add(1).read() };
    (value.tag as u32).wrapping_add(value.tail.len() as u32).wrapping_add(second)
}
"#;

// 当前测试文件明确使用 Win64；C 调用方独立提供原对象和长度两个载体。
const UNSIZED_DRIVER: &str = r#"
#include <stdint.h>
#include <stddef.h>
struct Tail { uint16_t tag; uint32_t tail[3]; };
uint32_t consume_unsized(const struct Tail *data, uintptr_t length);
static const void *expected;
static int seen;
void observe_unsized(const void *p) { if (p == expected) ++seen; }
int main(void) {
    struct Tail value = {17, {7, 11, 19}};
    expected = &value;
    return consume_unsized(&value, 3) != 31 || seen != 1;
}
"#;

const UNSIZED_GDB: &str = r#"
set pagination off
set confirm off
set charset UTF-8
break observe_unsized
run
set $observed = p
up
info args
set language c
if (void *)&value != $observed || value.tag != 17
  quit 21
end
printf "UNSIZED_LOCATION_OK\n"
continue
"#;

const GDB_EPILOGUE: &str = r#"
set pagination off
set confirm off
set charset UTF-8
break *(alpha + @RET_OFFSET@)
run
bt 2
printf "EPILOGUE_OK\n"
continue
"#;

#[test]
fn one_cu_preserves_modules_and_included_statement_files() {
    let (Some(gcc), Some(gdb)) = (tool("gcc"), tool("gdb")) else {
        eprintln!("SKIP: dwarf_link requires gcc and gdb; set FORGE_DWARF_TOOLS");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let dll = backend(root);
    for opt in [0, 2] {
        let dir = root.join(format!("target/dwarf-multifile/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("root.rs");
        std::fs::write(&src, "#![no_std]\nmod alpha;\nmod beta;\n").unwrap();
        std::fs::write(
            dir.join("alpha.rs"),
            r#"#[repr(C, align(64))] pub struct Alpha { pub first: u32, pub last: u32 }
unsafe extern "C" { fn observe_alpha(p: *mut Alpha); }
#[unsafe(no_mangle)] pub extern "C" fn alpha() -> u32 {
    include!("alpha_body.rs")
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("alpha_body.rs"),
            r#"{
    let mut local_a = Alpha { first: 11, last: 12 };
    unsafe { observe_alpha(&mut local_a) };
    local_a.first
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("beta.rs"),
            BETA.strip_prefix("#![no_std]\n").unwrap(),
        )
        .unwrap();
        let obj = dir.join("forge.obj");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!("-Zcodegen-backend={}", dll.display()))
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-Cpanic=abort",
                    "-Cdebuginfo=2",
                    "-Ccodegen-units=1",
                ])
                .arg(format!("-Copt-level={opt}"))
                .arg(format!("--emit=obj={}", obj.display()))
                .arg(&src),
        );
        // 从对象独立确认只生成一个 CU，避免测试实际上退化成每文件独立 CU。
        use object_file::{Object, ObjectSection};
        let bytes = std::fs::read(&obj).unwrap();
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        let info = file.section_by_name(".debug_info").unwrap();
        let data = info.data().unwrap();
        assert_eq!(
            u32::from_le_bytes(data[..4].try_into().unwrap()) as usize + 4,
            data.len()
        );
        let c = dir.join("driver.c");
        let exe = dir.join("probe.exe");
        std::fs::write(&c, DRIVER).unwrap();
        checked(
            Command::new(&gcc)
                .args(["-g", "-gdwarf-5", "-O0"])
                .arg(&c)
                .arg(&obj)
                .arg("-o")
                .arg(&exe),
        );
        checked(&mut Command::new(&exe));
        let script = dir.join("check.gdb");
        // 源文件断点必须解析并命中，返回帧必须指向 include! 的文件而非 crate 根。
        let commands = GDB.replace("break *observe_alpha", "break alpha_body.rs:3\nrun\nframe\ninfo locals\nprintf \"SOURCE_BREAK_OK\\n\"\ndelete breakpoints\nset language c\nbreak *observe_alpha")
            .replace("break *observe_c\nrun", "break *observe_c\ncontinue");
        std::fs::write(&script, commands).unwrap();
        let log = checked(
            Command::new(&gdb)
                .current_dir(&dir)
                .args(["-q", "-batch", "-x"])
                .arg(&script)
                .arg(&exe),
        );
        std::fs::write(dir.join("gdb.log"), &log).unwrap();
        for (function, source) in [
            ("in alpha ()", "alpha_body.rs:3"),
            ("in beta ()", "beta.rs:5"),
        ] {
            assert!(
                log.lines().any(|line| line.starts_with("#1 ")
                    && line.contains(function)
                    && line.contains(source)),
                "O{opt}: caller frame has wrong source for {function}: {log}"
            );
        }
        for expected in [
            "SOURCE_BREAK_OK",
            "ALPHA_OK",
            "BETA_OK",
            "GCC_OK",
            "alpha_body.rs:3",
            "alpha.rs",
            "beta.rs",
            "exited normally",
        ] {
            assert!(log.contains(expected), "O{opt}: missing {expected}: {log}");
        }
        for forbidden in [
            "DWARF Error",
            "No source file named",
            "No symbol",
            "Error in sourced command",
        ] {
            assert!(!log.contains(forbidden), "O{opt}: {log}");
        }
    }
}
const BETA: &str = r#"#![no_std]
#[repr(C, align(256))] pub struct Beta { pub first: u64, pub last: u32 }
unsafe extern "C" { fn observe_beta(p: *mut Beta); }
#[unsafe(no_mangle)] pub extern "C" fn beta() -> u64 {
    let mut local_b = Beta { first: 23, last: 24 };
    unsafe { observe_beta(&mut local_b) };
    local_b.first
}
"#;
const DRIVER: &str = r#"
#include <stdint.h>
uint32_t alpha(void);
uint64_t beta(void);
void observe_alpha(uint32_t *p) { p[0] = 41; }
void observe_beta(uint64_t *p) { p[0] = 42; }
void observe_c(int *p) { *p += 1; }
int main(void) {
    int c_local = 77;
    if (alpha() != 41 || beta() != 42) return 1;
    observe_c(&c_local);
    return c_local != 78;
}
"#;
const GDB: &str = r#"
set pagination off
set confirm off
set charset UTF-8
break *observe_alpha
break *observe_beta
break *observe_c
run
set $observed = $rcx
up
info locals
info line alpha
set language c
if (unsigned long long)&local_a != $observed || local_a.first != 11 || local_a.last != 12 || sizeof(local_a) != 64
  quit 21
end
printf "ALPHA_OK\n"
set language auto
continue
set $observed = $rcx
up
info locals
info line beta
set language c
if (unsigned long long)&local_b != $observed || local_b.first != 23 || local_b.last != 24 || sizeof(local_b) != 256
  quit 22
end
printf "BETA_OK\n"
set language auto
continue
set $observed = $rcx
up
info locals
if (unsigned long long)&c_local != $observed || c_local != 77
  quit 23
end
printf "GCC_OK\n"
continue
"#;
