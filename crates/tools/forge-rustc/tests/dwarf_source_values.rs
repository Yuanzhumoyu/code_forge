//! 真实调试器检查 MIR 常量、复合源码变量与切片模式投影。
#![cfg(all(windows, target_arch = "x86_64"))]
use object_file::{Object, ObjectSection};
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
fn constants_and_composite_variables_survive_mir_optimization_in_the_debugger() {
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
        eprintln!("SKIP: dwarf_source_values requires GCC and GDB; set FORGE_DWARF_TOOLS");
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
        "target/tmp/dwarf-source-values/{}-{nonce}",
        std::process::id()
    ));
    eprintln!("dwarf-source-values: fixture={}", directory.display());
    for opt in [0, 2] {
        let dir = directory.join(format!("o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source_values.rs");
        let object = dir.join("source_values.obj");
        let mir = dir.join("source_values.mir");
        let driver = dir.join("driver.c");
        let executable = dir.join("probe.exe");
        let script = dir.join("check.gdb");
        std::fs::write(&source, LIBRARY).unwrap();
        std::fs::write(&driver, DRIVER).unwrap();
        std::fs::write(&script, GDB).unwrap();
        let compiler = checked(
            "rustc",
            Command::new("rustc")
                .current_dir(&dir)
                .env("FORGE_TRACE_VAR", "1")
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
                .arg(format!(
                    "--emit=obj={},mir={}",
                    object.display(),
                    mir.display()
                ))
                .arg(&source),
            &dir,
        );
        if opt == 2 {
            assert!(
                compiler.contains("(nested: Nested)"),
                "fixture did not produce actual nested MIR fragments: {compiler}"
            );
            assert!(
                compiler.contains("scalar => const") && compiler.contains("text => const"),
                "fixture did not produce MIR constant descriptions: {compiler}"
            );
            assert!(
                compiler.contains("array => const") && compiler.contains("empty => const"),
                "fixture did not produce aggregate and zero-sized constant descriptions: {compiler}"
            );
        }
        let lowered = std::fs::read_to_string(&mir).unwrap();
        assert!(
            lowered.contains("[1:-1]") && lowered.contains("[-1 of 2]"),
            "fixture did not produce MIR Subslice and tail ConstantIndex: {lowered}"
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
            log.contains("SOURCE_VALUES_OK")
                && log.matches("PROJECTED_VALUES_OK").count() == 3
                && log.contains("exited normally"),
            "O{opt}: {log}"
        );
        let failed_bounds = log
            .split("BOUND_FAILURE_BEGIN")
            .nth(1)
            .unwrap()
            .split("BOUND_FAILURE_END")
            .next()
            .unwrap();
        assert_eq!(
            failed_bounds.matches("<optimized out>").count(),
            2,
            "O{opt}: {log}"
        );
        for forbidden in ["DWARF Error", "No symbol", "Error in sourced command"] {
            assert!(!log.contains(forbidden), "O{opt}: {log}");
        }
    }
}

#[test]
fn optimized_shared_reference_fragments_use_mutable_parameter_storage() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let backend = std::env::var_os("FORGE_DWARF_BACKEND")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/debug/forge_rustc.dll"));
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = root.join(format!(
        "target/tmp/dwarf-reference-fragments/{}-{nonce}",
        std::process::id()
    ));
    eprintln!("dwarf-reference-fragments: fixture={}", directory.display());
    for opt in [0, 2] {
        let dir = directory.join(format!("o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("reference_fragments.rs");
        let object = dir.join("reference_fragments.obj");
        let mir = dir.join("reference_fragments.mir");
        let driver = dir.join("driver.c");
        let executable = dir.join("probe.exe");
        std::fs::write(&source, REFERENCE_FRAGMENTS).unwrap();
        std::fs::write(&driver, REFERENCE_DRIVER).unwrap();
        let compiler = checked(
            "rustc",
            Command::new("rustc")
                .env("FORGE_TRACE_VAR", "1")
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
                .arg(format!(
                    "--emit=obj={},mir={}",
                    object.display(),
                    mir.display()
                ))
                .arg(&source),
            &dir,
        );
        if opt == 2 {
            // 必须真正触发 GVN 的存储替代，避免只测试普通闭包后误报回归覆盖。
            assert!(compiler.contains(").1: &Mask) => _1"), "{compiler}");
            assert!(
                std::fs::read_to_string(&mir)
                    .unwrap()
                    .contains("_1: &mut Mask")
            );
        }
        let bytes = std::fs::read(&object).unwrap();
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        // 发射器使用 DW_FORM_string，名称直接保存在 DIE 节中。
        let strings = file.section_by_name(".debug_info").unwrap().data().unwrap();
        for name in [b"&Mask\0".as_slice(), b"&mut Mask\0", b"probe_index\0"] {
            assert!(strings.windows(name.len()).any(|value| value == name));
        }
        // 独立 C 调用者检查真实参数和返回值；LLVM 链接器来自环境路径。
        checked(
            "clang",
            Command::new("clang")
                .arg(&driver)
                .arg(&object)
                .arg("-o")
                .arg(&executable),
            &dir,
        );
        checked("execution", &mut Command::new(&executable), &dir);
    }
}

// 从真实 hashbrown 的闭包探测模式缩减而来，不依赖第三方缓存或主机位宽。
const REFERENCE_FRAGMENTS: &str = r#"#![no_std]
#[repr(C)] pub struct Mask { pub bucket_mask: usize }
impl Mask {
    #[inline]
    fn same(&self, x: usize, y: usize, origin: usize) -> bool {
        let probe_seq_pos = origin & self.bucket_mask;
        let probe_index = |pos: usize| (pos.wrapping_sub(probe_seq_pos) & self.bucket_mask).wrapping_shr(4);
        probe_index(x) == probe_index(y)
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn capture_probe(mask: &mut Mask, x: usize, y: usize, origin: usize) -> bool {
    mask.same(x, y, origin)
}
"#;

const REFERENCE_DRIVER: &str = r#"
#include <stdbool.h>
#include <stdint.h>
struct Mask { uintptr_t bucket_mask; };
bool capture_probe(struct Mask *, uintptr_t, uintptr_t, uintptr_t);
int main(void) {
    struct Mask mask = {255};
    for (uintptr_t origin = 0; origin < 256; origin += 17) {
        for (uintptr_t x = 0; x < 256; x += 7) {
            for (uintptr_t y = 0; y < 256; y += 13) {
                bool expected = (((x-origin)&mask.bucket_mask)/16) == (((y-origin)&mask.bucket_mask)/16);
                if (capture_probe(&mask, x, y, origin) != expected) return 1;
            }
        }
    }
    return mask.bucket_mask != 255;
}
"#;

const LIBRARY: &str = r#"#![no_std]
#[repr(C)] struct Pair { first: u32, second: u32 }
#[repr(C)] struct Nested { tag: u8, pair: Pair, tail: u16 }
#[repr(C)] struct Record { value: u64, pointer: &'static u32 }
static WORDS: [u32; 3] = [7, 11, 19];
const POINTER: &u32 = &WORDS[1];
const ARRAY: [u8; 5] = [7, 11, 19, 23, 31];
const RECORD: Record = Record { value: 0x123456789abcdef0, pointer: &WORDS[1] };
unsafe extern "C" { fn observe_source_values(); }
unsafe extern "C" { fn observe_projected_values(); }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn projected_values(data: *const u32, count: usize) -> u32 {
    let values = unsafe { core::slice::from_raw_parts(data, count) };
    let [first, middle @ .., last] = values else { return 0; };
    let [second, interior @ ..] = middle else { return 0; };
    let array = [11u32, 13, 17, 19, 23];
    let [array_first, array_middle @ .., array_last] = &array;
    unsafe { observe_projected_values(); }
    *first + *second + *last + middle.len() as u32 + interior.len() as u32
        + *array_first + unsafe { array_middle.as_ptr().read() } + *array_last
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn source_values(input: u32) -> u32 {
    let scalar: u128 = 0x123456789abcdef00123456789abcdef;
    let signed: i64 = -123456789;
    let pointer = POINTER;
    let text = "forge";
    let slice: &[u32] = &WORDS;
    let array = ARRAY;
    let empty = ();
    let _ = array;
    let _ = empty;
    let record = RECORD;
    let pair = Pair { first: input + 7, second: input + 19 };
    let nested = Nested { tag: 17, pair: Pair { first: input + 23, second: input + 31 }, tail: 37 };
    unsafe { observe_source_values(); }
    pair.first + pair.second + nested.pair.first + nested.pair.second
        + (scalar as u32 & 255) + (signed as u32 & 255) + *pointer
        + text.len() as u32 + slice.len() as u32 + (record.value as u32 & 255) + *record.pointer
        + nested.tag as u32 + nested.tail as u32
}
"#;

const DRIVER: &str = r#"
#include <stdint.h>
uint32_t source_values(uint32_t);
uint32_t projected_values(const uint32_t *, uintptr_t);
void observe_source_values(void) {}
void observe_projected_values(void) {}
int main(void) {
    const uint32_t values[7] = {7, 11, 19, 23, 31, 37, 41};
    if (source_values(5) != 898) return 1;
    return projected_values(values, 3) != 85 || projected_values(values, 5) != 101
        || projected_values(values, 7) != 115;
}
"#;

const GDB: &str = r#"
set pagination off
set confirm off
set charset UTF-8
break observe_source_values
run
up
set language rust
info locals
print scalar
print signed
print *pointer
print text
print slice
print array
print empty
print record
print pair
print nested
if scalar != 0x123456789abcdef00123456789abcdef || signed != -123456789
  quit 31
end
if *pointer != 11 || slice[0] != 7 || slice[1] != 11 || slice[2] != 19
  quit 32
end
if text[0] != 102 || text[4] != 101
  quit 33
end
if record.value != 0x123456789abcdef0 || *record.pointer != 11
  quit 34
end
if array[0] != 7 || array[1] != 11 || array[2] != 19 || array[3] != 23 || array[4] != 31
  quit 36
end
if pair.first != 12 || pair.second != 24 || nested.tag != 17 || nested.pair.first != 28 || nested.pair.second != 36 || nested.tail != 37
  quit 35
end
printf "SOURCE_VALUES_OK\n"
break observe_projected_values
continue
up
set language rust
print first
print middle
print last
print second
print interior
print array_middle
if *first != 7 || *second != 11 || *last != 19 || middle[0] != 11
  quit 41
end
if *array_first != 11 || *array_last != 23 || (*array_middle)[0] != 13 || (*array_middle)[2] != 19
  quit 42
end
set language c
if middle.length != 1 || interior.length != 0
  quit 43
end
printf "PROJECTED_VALUES_OK\n"
printf "BOUND_FAILURE_BEGIN\n"
set values.length = 1
print first
print last
set values.length = 3
printf "BOUND_FAILURE_END\n"
continue
up
set language rust
if *first != 7 || *second != 11 || *last != 31 || middle[2] != 23 || interior[1] != 23
  quit 44
end
set language c
if middle.length != 3 || interior.length != 2
  quit 45
end
printf "PROJECTED_VALUES_OK\n"
continue
up
set language rust
if *first != 7 || *second != 11 || *last != 41 || middle[4] != 37 || interior[3] != 37
  quit 46
end
set language c
if middle.length != 5 || interior.length != 4
  quit 47
end
printf "PROJECTED_VALUES_OK\n"
continue
"#;
