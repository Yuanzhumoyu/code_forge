//! panic 边界使用独立 LLVM 输出和观察者核对消息、源位置及终止行为。
//! 执行驱动为 Windows；程序参数和字段布局由 Rust 类型决定，不假定位宽。
#![cfg(windows)]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}
fn checked(command: &mut Command) -> Output {
    let out = run(command, Duration::from_secs(300));
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn run(command: &mut Command, timeout: Duration) -> Output {
    // 错误的失败分支可能无限循环；持续排空管道并在超时后回收，不能挂住门禁。
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    };
    assert!(
        !timed_out,
        "{command:?} timed out: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn execute(exe: &Path) -> Output {
    run(
        Command::new(exe).env("RUST_BACKTRACE", "0"),
        Duration::from_secs(60),
    )
}
fn compile(source: &Path, exe: &Path, opt: u8, forge: bool, extra: &[String]) {
    let mut command = Command::new("rustc");
    command
        .current_dir(source.parent().unwrap())
        .args([
            "--edition=2024",
            "-Cpanic=abort",
            "-Ccodegen-units=1",
            "-Coverflow-checks=yes",
        ])
        .arg(format!("-Copt-level={opt}"));
    if forge {
        command.arg(format!(
            "-Zcodegen-backend={}",
            root().join("target/debug/forge_rustc.dll").display()
        ));
    }
    checked(command.args(extra).arg(source).arg("-o").arg(exe));
}

const CASES: &[(&str, &str, &str)] = &[
    (
        "bounds",
        "let a = [3u8, 5, 7]; let _ = a[std::hint::black_box(9usize)];",
        "index out of bounds: the len is 3 but the index is 9",
    ),
    (
        "add",
        "let _ = std::hint::black_box(u8::MAX) + 1;",
        "attempt to add with overflow",
    ),
    (
        "sub",
        "let _ = std::hint::black_box(0u16) - 1;",
        "attempt to subtract with overflow",
    ),
    (
        "mul",
        "let _ = std::hint::black_box(u32::MAX) * 2;",
        "attempt to multiply with overflow",
    ),
    (
        "neg",
        "let _ = -std::hint::black_box(i32::MIN);",
        "attempt to negate with overflow",
    ),
    (
        "divzero",
        "let _ = 13 / std::hint::black_box(0i32);",
        "attempt to divide by zero",
    ),
    (
        "remzero",
        "let _ = 13 % std::hint::black_box(0i32);",
        "attempt to calculate the remainder with a divisor of zero",
    ),
    (
        "divoverflow",
        "let _ = std::hint::black_box(i32::MIN) / -1;",
        "attempt to divide with overflow",
    ),
    (
        "removerflow",
        "let _ = std::hint::black_box(i32::MIN) % -1;",
        "attempt to calculate the remainder with overflow",
    ),
    (
        "shift",
        "let _ = 1u32 << std::hint::black_box(32u32);",
        "attempt to shift left with overflow",
    ),
    (
        "null",
        "let p = std::hint::black_box(core::ptr::null::<u32>()); let _ = unsafe { *p };",
        "null pointer dereference occurred",
    ),
    (
        "misaligned",
        "let data = [0u32; 2]; let p = data.as_ptr().cast::<u8>().wrapping_add(1).cast::<u32>(); let _ = unsafe { *std::hint::black_box(p) };",
        "misaligned pointer dereference: address must be a multiple of",
    ),
];

#[test]
fn standard_handler_matches_llvm_messages_and_track_caller() {
    let dir = root().join("target/panic-boundary/standard");
    std::fs::create_dir_all(&dir).unwrap();
    for opt in [0, 2] {
        for (name, body, message) in CASES {
            let source = dir.join(format!("{name}.rs"));
            // track_caller 将观测点固定在 main 的调用处，而不是低层断言内部。
            std::fs::write(&source, format!("#[inline(never)]\n#[track_caller]\nfn fail() {{ {body} }}\nfn main() {{ fail(); }}\n")).unwrap();
            let mut reference_location = None;
            for forge in [false, true] {
                let exe = dir.join(format!("{name}-{opt}-{forge}.exe"));
                // 指针检查由 debug-assertions 控制，O2 也显式保留；检查失败前不执行解引用。
                compile(
                    &source,
                    &exe,
                    opt,
                    forge,
                    &["-Cdebug-assertions=yes".into()],
                );
                let output = execute(&exe);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    !output.status.success() && stderr.contains(message),
                    "{name} O{opt} forge={forge}: {}\n{stderr}",
                    output.status
                );
                // 新 nightly 会打印线程 ID；只比较稳定的文件、行、列。
                let location = stderr
                    .lines()
                    .find_map(|line| {
                        line.split_once("panicked at ")
                            .map(|(_, location)| location)
                    })
                    .unwrap()
                    .to_owned();
                if forge {
                    assert_eq!(Some(location), reference_location, "{name} O{opt}");
                } else {
                    reference_location = Some(location);
                }
            }
        }
    }
}

#[test]
fn overflow_policy_keeps_mandatory_checks_and_inherits_at_call_site() {
    let dir = root().join("target/panic-boundary/policy");
    std::fs::create_dir_all(&dir).unwrap();
    let library = dir.join("inherited.rs");
    // 跨 crate 内联带来的可选检查采用调用方策略，而不是定义方编译开关。
    std::fs::write(
        &library,
        r#"#![feature(rustc_attrs)]
#![allow(internal_features)]
#[inline(always)]
#[rustc_inherit_overflow_checks]
pub fn add(value: u8) -> u8 { value + 1 }
"#,
    )
    .unwrap();
    let rlib = dir.join("libinherited.rlib");
    checked(
        Command::new("rustc")
            .args([
                "--crate-type=rlib",
                "--crate-name=inherited",
                "-Coverflow-checks=yes",
                "-Cpanic=abort",
            ])
            .arg(&library)
            .arg("-o")
            .arg(&rlib),
    );
    for opt in [0, 2] {
        for (name, body, message) in std::iter::once((
            "wrapped",
            "std::process::exit(inherited::add(std::hint::black_box(u8::MAX)) as i32);",
            "",
        ))
        .chain(CASES.iter().copied().filter(|(name, _, _)| {
            matches!(*name, "divzero" | "remzero" | "divoverflow" | "removerflow")
        })) {
            let source = dir.join(format!("{name}.rs"));
            std::fs::write(&source, format!("fn main() {{ {body} }}")).unwrap();
            for forge in [false, true] {
                let exe = dir.join(format!("{name}-{opt}-{forge}.exe"));
                compile(
                    &source,
                    &exe,
                    opt,
                    forge,
                    &[
                        "-Coverflow-checks=no".into(),
                        "--extern".into(),
                        format!("inherited={}", rlib.display()),
                    ],
                );
                let output = execute(&exe);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if message.is_empty() {
                    assert!(
                        output.status.success(),
                        "{name} O{opt} forge={forge}: {stderr}"
                    );
                } else {
                    assert!(
                        !output.status.success() && stderr.contains(message),
                        "{name} O{opt} forge={forge}: {stderr}"
                    );
                }
            }
        }
    }
}

#[test]
fn custom_handler_receives_real_info_observed_by_llvm() {
    let dir = root().join("target/panic-boundary/custom");
    std::fs::create_dir_all(&dir).unwrap();
    let observer = dir.join("observer.rs");
    std::fs::write(
        &observer,
        r#"#![no_std]
unsafe extern "system" { fn ExitProcess(code: u32) -> !; }
pub fn observe(info: &core::panic::PanicInfo, file: &str, line: u32, column: u32) -> ! {
    let Some(location) = info.location() else { unsafe { ExitProcess(1) } };
    let message = info.message();
    let Some(message) = message.as_str() else { unsafe { ExitProcess(2) } };
    let ok = location.file() == file && location.line() == line && location.column() == column
        && message == "attempt to add with overflow";
    unsafe { ExitProcess(if ok { 73 } else { 3 }) }
}
"#,
    )
    .unwrap();
    let rlib = dir.join("libobserver.rlib");
    checked(
        Command::new("rustc")
            .current_dir(&dir)
            .args([
                "--edition=2024",
                "--crate-type=rlib",
                "--crate-name=observer",
                "-Cpanic=abort",
            ])
            .arg(&observer)
            .arg("-o")
            .arg(&rlib),
    );
    let source = dir.join("program.rs");
    std::fs::write(
        &source,
        r#"#![no_std]
#![no_main]
#[inline(never)]
#[track_caller]
fn fail() { let _ = core::hint::black_box(u8::MAX) + 1; }
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() { fail(); }
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! { observer::observe(info, file!(), 7, 38) }
"#,
    )
    .unwrap();
    let extra = vec!["--extern".into(), format!("observer={}", rlib.display()),
        "-Clink-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib".into()];
    for opt in [0, 2] {
        for forge in [false, true] {
            let exe = dir.join(format!("custom-{opt}-{forge}.exe"));
            compile(&source, &exe, opt, forge, &extra);
            let out = execute(&exe);
            assert_eq!(
                out.status.code(),
                Some(73),
                "O{opt} forge={forge}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
