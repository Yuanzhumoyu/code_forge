//! 真实调试器检查完整函数签名、嵌套内联帧与同名源码变量身份。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/dwarf_signatures.rs"]
mod dwarf_signatures;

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
fn inline_arguments_and_shadowed_variables_belong_to_their_actual_frames() {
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
        eprintln!("SKIP: dwarf_scopes requires GCC, GDB and objdump; set FORGE_DWARF_TOOLS");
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
        "target/tmp/dwarf-scopes/{}-{nonce}",
        std::process::id()
    ));
    eprintln!("dwarf-scopes: fixture={}", directory.display());
    for opt in [0, 2] {
        let dir = directory.join(format!("o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("scopes.rs");
        let object = dir.join("scopes.obj");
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
                .env("FORGE_TRACE_VAR", "1")
                .env("FORGE_DUMP_LINES", "1")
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
        let dump = checked(
            "objdump",
            Command::new(tool("objdump"))
                .args(["--dwarf=info", "--wide"])
                .arg(&object),
            &dir,
        );
        dwarf_signatures::verify(&dump, opt == 2);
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
        for marker in [
            "LEAF_VALUES_OK",
            "MIDDLE_VALUES_OK",
            "PHYSICAL_VALUES_OK",
            "exited normally",
        ] {
            assert!(log.contains(marker), "O{opt}: missing {marker}: {log}");
        }
        let signature = log
            .split_once("SIGNATURE_BEGIN")
            .unwrap()
            .1
            .split_once("SIGNATURE_END")
            .unwrap()
            .0;
        assert!(
            signature.contains("fn (u32, i16, u8) -> u64"),
            "missing declared types for unnamed or optimized parameters: {signature}"
        );
        assert_eq!(
            signature.matches("input = 5").count(),
            1,
            "duplicate named parameter: {signature}"
        );
        assert!(
            log.contains("GENERIC_U32_OK")
                && log.contains("GENERIC_U64_OK")
                && log.contains("TUPLE_SIGNATURE_OK")
                && log.contains("CAPTURED_CLOSURE_OK")
                && log.contains("RUST_CALL_TUPLE_OK")
                && log.contains("CLOSURE_POINTER_OK")
                && log.contains("REIFIED_CALLER_OK")
                && log.contains("TUPLE_FORMS_OK")
                && log.contains("ENUM_LAYOUTS_OK")
                && log.contains("DirectEnum::Empty")
                && log
                    .split_once("NICHE_EMPTY_BEGIN")
                    .unwrap()
                    .1
                    .split_once("NICHE_EMPTY_END")
                    .unwrap()
                    .0
                    .trim()
                    .ends_with("::Empty"),
            "missing generic or tuple source signature validation: {log}"
        );
        let physical_args = log
            .split_once("PHYSICAL_ARGS_BEGIN")
            .unwrap()
            .1
            .split_once("PHYSICAL_ARGS_END")
            .unwrap()
            .0;
        assert!(
            physical_args.lines().any(|line| line.trim() == "input = 5"),
            "O{opt}: {physical_args}"
        );
        assert!(
            !physical_args.contains("self =") && !physical_args.contains("amount ="),
            "inline parameters escaped to the physical frame: {physical_args}"
        );
        if opt == 2 {
            assert!(
                log.contains("Worker::leaf") && log.contains("Worker::middle"),
                "missing actual nested inline frames: {log}"
            );
            let backtrace = log
                .split_once("LEAF_BACKTRACE_BEGIN")
                .unwrap()
                .1
                .split_once("LEAF_BACKTRACE_END")
                .unwrap()
                .0;
            assert!(
                backtrace.contains("Worker::leaf")
                    && backtrace.contains("Worker::middle")
                    && backtrace.contains("nested_probe"),
                "O2 did not expose the complete inline call chain: {backtrace}"
            );
        }
        for forbidden in ["DWARF Error", "No symbol", "Error in sourced command"] {
            assert!(!log.contains(forbidden), "O{opt}: {log}");
        }
    }
}

const LIBRARY: &str = r#"#![no_std]
#![feature(fn_traits, unboxed_closures)]
#[repr(C)] struct Worker { bias: u32 }
unsafe extern "C" { fn observe_leaf(); fn observe_middle(); fn observe_physical(); }
unsafe extern "C" { fn observe_signature(); }
unsafe extern "C" { fn observe_generic(); fn observe_tuple(); }
unsafe extern "C" { fn observe_capture(); fn observe_rust_call(); fn observe_closure_pointer(); }
unsafe extern "C" { fn observe_reified(); fn observe_tuple_forms(); }
#[repr(C)] struct TuplePair(u16, u32);
enum TupleEnum { Only(u16, u32) }
#[repr(i8)] enum DirectEnum { Empty = -1, Pair(u16, u32) = 7, Named { amount: u32 } = 11 }
enum NicheEnum<'a> { Empty, Full(&'a u32) }
static REFERENT: u32 = 29;
#[unsafe(no_mangle)]
pub extern "C" fn tuple_forms() -> u64 {
    let pair = TuplePair(3, 9);
    let value = TupleEnum::Only(5, 17);
    let direct_empty = DirectEnum::Empty;
    let direct_pair = DirectEnum::Pair(2, 19);
    let direct_named = DirectEnum::Named { amount: 31 };
    let niche_empty = NicheEnum::Empty;
    let niche_full = NicheEnum::Full(&REFERENT);
    unsafe { observe_tuple_forms(); }
    let TupleEnum::Only(left, right) = value;
    let direct = match direct_pair { DirectEnum::Pair(a, b) => a as u64 + b as u64, _ => 0 };
    let named = match direct_named { DirectEnum::Named { amount } => amount as u64, _ => 0 };
    let niche = match niche_full { NicheEnum::Full(value) => *value as u64, _ => 0 };
    pair.0 as u64 + pair.1 as u64 + left as u64 + right as u64 + direct + named + niche
        + u64::from(!matches!(direct_empty, DirectEnum::Empty) || !matches!(niche_empty, NicheEnum::Empty))
}
#[track_caller]
#[inline(never)]
fn reified(left: u16, right: u32) -> u64 {
    unsafe { observe_reified(); }
    let site = core::panic::Location::caller();
    left as u64 + right as u64 + u64::from(site.line() != 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn reification_probe() -> u64 {
    let pointer: fn(u16, u32) -> u64 = reified;
    core::hint::black_box(pointer)(11, 23)
}
#[repr(C)] struct Callable { bias: u32 }
impl FnOnce<(u16, u32)> for Callable {
    type Output = u64;
    #[inline(never)]
    extern "rust-call" fn call_once(self, args: (u16, u32)) -> u64 {
        unsafe { observe_rust_call(); }
        self.bias as u64 + args.0 as u64 + args.1 as u64
    }
}
#[inline(never)]
fn run_once<F: FnOnce(u16, u32) -> u64>(function: F, left: u16, right: u32) -> u64 {
    function(left, right)
}
#[unsafe(no_mangle)]
pub extern "C" fn callable_probe() -> u64 {
    let bias = 11u32;
    let captured = move |left: u16, right: u32| {
        unsafe { observe_capture(); }
        bias as u64 + left as u64 + right as u64
    };
    let first = run_once(captured, 3, 7);
    let second = Callable { bias: 17 }(5, 13);
    let pointer: fn(u16, u32) -> u64 = |left, right| {
        unsafe { observe_closure_pointer(); }
        left as u64 + right as u64
    };
    first + second + pointer(7, 19)
}
#[inline(always)]
fn generic_echo<T: Copy>(value: T) -> T {
    unsafe { observe_generic(); }
    value
}
#[inline(always)]
fn tuple_sum((left, right): (u16, u32)) -> u64 {
    unsafe { observe_tuple(); }
    left as u64 + right as u64
}
#[unsafe(no_mangle)]
pub extern "C" fn generic_probe(input: u32) -> u64 {
    let first = generic_echo(input);
    let second = generic_echo(input as u64 + 11);
    first as u64 + second + tuple_sum((3, 7))
}
#[unsafe(no_mangle)]
pub extern "C" fn source_signature(input: u32, _: i16, _: u8) -> u64 {
    unsafe { observe_signature(); }
    input as u64 + 7
}
impl Worker {
    #[inline(always)]
    fn leaf(&self, amount: u32) -> u32 {
        let shadow = amount + 3;
        unsafe { observe_leaf(); }
        shadow + self.bias
    }
    #[inline(always)]
    fn middle(&self, input: u32) -> u32 {
        let shadow = input + 7;
        let nested = self.leaf(shadow);
        unsafe { observe_middle(); }
        nested + shadow
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn nested_probe(input: u32) -> u32 {
    let worker = Worker { bias: 11 };
    let shadow = input + 19;
    let nested = worker.middle(input);
    unsafe { observe_physical(); }
    nested + shadow
}
"#;

const DRIVER: &str = r#"
#include <stdint.h>
uint32_t nested_probe(uint32_t);
uint64_t source_signature(uint32_t, int16_t, uint8_t);
uint64_t generic_probe(uint32_t);
uint64_t callable_probe(void);
uint64_t reification_probe(void);
uint64_t tuple_forms(void);
void observe_leaf(void) {}
void observe_middle(void) {}
void observe_physical(void) {}
void observe_signature(void) {}
void observe_generic(void) {}
void observe_tuple(void) {}
void observe_capture(void) {}
void observe_rust_call(void) {}
void observe_closure_pointer(void) {}
void observe_reified(void) {}
void observe_tuple_forms(void) {}
int main(void) { return nested_probe(5) != 62 || source_signature(5, -7, 11) != 12 || generic_probe(5) != 31 || callable_probe() != 82 || reification_probe() != 35 || tuple_forms() != 115; }
"#;

const GDB: &str = r#"
set pagination off
set confirm off
set charset UTF-8
set language rust
break observe_leaf
break observe_middle
break observe_physical
run
up
printf "LEAF_BACKTRACE_BEGIN\n"
backtrace
printf "LEAF_BACKTRACE_END\n"
info args
print shadow
if amount != 12 || shadow != 15 || (*self).bias != 11
  quit 41
end
printf "LEAF_VALUES_OK\n"
continue
up
info args
print shadow
print nested
if input != 5 || shadow != 12 || nested != 26 || (*self).bias != 11
  quit 42
end
printf "MIDDLE_VALUES_OK\n"
continue
up
printf "PHYSICAL_ARGS_BEGIN\n"
info args
printf "PHYSICAL_ARGS_END\n"
print shadow
print nested
if input != 5 || shadow != 24 || nested != 38
  quit 43
end
printf "PHYSICAL_VALUES_OK\n"
break observe_signature
continue
up
set language rust
printf "SIGNATURE_BEGIN\n"
whatis source_signature
info args
printf "SIGNATURE_END\n"
break observe_generic
break observe_tuple
continue
up
set language rust
whatis value
if sizeof(value) != 4 || value != 5
  quit 44
end
printf "GENERIC_U32_OK\n"
continue
up
whatis value
if sizeof(value) != 8 || value != 16
  quit 45
end
printf "GENERIC_U64_OK\n"
continue
up
whatis left
whatis right
if left != 3 || right != 7
  quit 46
end
printf "TUPLE_SIGNATURE_OK\n"
break observe_capture
break observe_rust_call
break observe_closure_pointer
continue
up
set language rust
printf "CAPTURED_SIGNATURE_BEGIN\n"
backtrace
info args
whatis left
whatis right
if left != 3 || right != 7 || bias != 11
  quit 47
end
printf "CAPTURED_SIGNATURE_END\n"
printf "CAPTURED_CLOSURE_OK\n"
continue
up
printf "RUST_CALL_SIGNATURE_BEGIN\n"
info args
whatis self
whatis args
if self.bias != 17 || args.0 != 5 || args.1 != 13
  quit 48
end
printf "RUST_CALL_SIGNATURE_END\n"
printf "RUST_CALL_TUPLE_OK\n"
continue
up
printf "POINTER_SIGNATURE_BEGIN\n"
backtrace
info args
whatis left
whatis right
if left != 7 || right != 19
  quit 49
end
printf "POINTER_SIGNATURE_END\n"
printf "CLOSURE_POINTER_OK\n"
break observe_reified
break observe_tuple_forms
continue
up
printf "REIFIED_SIGNATURE_BEGIN\n"
backtrace
info args
if left != 11 || right != 23
  quit 50
end
printf "REIFIED_SIGNATURE_END\n"
printf "REIFIED_CALLER_OK\n"
continue
up
print pair
print value
if pair.0 != 3 || pair.1 != 9 || value.0 != 5 || value.1 != 17
  quit 51
end
print direct_empty
print direct_pair
print direct_named
printf "NICHE_EMPTY_BEGIN\n"
print niche_empty
printf "NICHE_EMPTY_END\n"
print niche_full
if direct_pair.0 != 2 || direct_pair.1 != 19 || direct_named.amount != 31 || *niche_full.0 != 29
  quit 52
end
printf "ENUM_LAYOUTS_OK\n"
printf "TUPLE_FORMS_OK\n"
continue
"#;
