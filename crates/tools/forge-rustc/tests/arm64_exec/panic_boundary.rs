//! AArch64 的真实 panic 信息由独立 LLVM 观察者读取，禁止用空循环 handler 掩盖错误。
use super::*;

#[test]
fn panic_info_and_caller_location_cross_llvm_boundary() {
    let (Some(clang), Some(linker), Some(qemu)) = (tool("clang"), tool("ld.lld"), qemu_aarch64())
    else {
        eprintln!("SKIP: panic AArch64 execution needs clang, ld.lld and QEMU");
        return;
    };
    let dll = backend_dll();
    assert!(dll.is_file(), "build forge-rustc first");
    let rustc = forge_test_model::tools::find_program("RUSTC", "rustc").expect("测试编译器");
    let dir = workspace_root().join("target/panic-boundary/aarch64");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let builtins = &libraries.compiler_builtins.rlib;
    let observer = dir.join("observer.rs");
    std::fs::write(
        &observer,
        r#"#![no_std]
unsafe extern "C" { fn finish(code: usize) -> !; }
// 裸机无 libc；逐字节核对内容，不引入 memcmp 桩替代真实比较。
fn equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() { return false; }
    let mut i = 0;
    while i < a.len() {
        if a.as_bytes()[i] != b.as_bytes()[i] { return false; }
        i += 1;
    }
    true
}
pub fn observe(info: &core::panic::PanicInfo, file: &str, line: u32, column: u32) -> ! {
    let Some(location) = info.location() else { unsafe { finish(1) } };
    let Some(message) = info.message().as_str() else { unsafe { finish(2) } };
    let ok = equal(location.file(), file) && location.line() == line && location.column() == column
        && equal(message, "attempt to add with overflow");
    unsafe { finish(if ok { 73 } else { 3 }) }
}
"#,
    )
    .unwrap();
    let rlib = dir.join("libobserver.rlib");
    assert_ok(
        &run(libraries
            .rustc_command(&rustc)
            .args([
                "--edition=2024",
                "--target=aarch64-unknown-none",
                "--crate-type=rlib",
                "--crate-name=observer",
                "-Cpanic=abort",
            ])
            .arg(&observer)
            .arg("-o")
            .arg(&rlib)),
        "compile LLVM observer",
    );
    let source = dir.join("program.rs");
    std::fs::write(
        &source,
        r#"#![no_std]
#[inline(never)]
#[track_caller]
fn fail() { let _ = core::hint::black_box(u8::MAX) + 1; }
#[unsafe(no_mangle)]
pub extern "C" fn forge_entry() { fail(); }
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! { observer::observe(info, file!(), 6, 35) }
"#,
    )
    .unwrap();
    let startup = dir.join("start.s");
    let startup_object = dir.join("start.o");
    // ISA 寄存器与 semihosting 协议仅属于执行驱动，lowering 不依赖此布局。
    std::fs::write(
        &startup,
        r#"
.text
.global _start
_start:
    ldr x9, =0x40080000
    mov sp, x9
    mov x0, #(3 << 20)
    msr cpacr_el1, x0
    isb
    bl forge_entry
    mov x0, #4
.global finish
finish:
    sub sp, sp, #16
    movz x2, #0x2, lsl #16
    movk x2, #0x26
    str x2, [sp]
    str x0, [sp, #8]
    mov x1, sp
    mov x0, #0x18
    hlt #0xf000
"#,
    )
    .unwrap();
    assert_ok(
        &run(Command::new(&clang)
            .arg("--target=aarch64-unknown-none")
            .arg("-c")
            .arg(&startup)
            .arg("-o")
            .arg(&startup_object)),
        "assemble panic startup",
    );
    for opt in [0, 2] {
        for forge in [false, true] {
            let object = dir.join(format!("panic-{opt}-{forge}.o"));
            let executable = dir.join(format!("panic-{opt}-{forge}.elf"));
            let mut command = libraries.rustc_command(&rustc);
            command
                .current_dir(&dir)
                .args([
                    "--edition=2024",
                    "--target=aarch64-unknown-none",
                    "--crate-type=lib",
                    "--emit=obj",
                    "-Cpanic=abort",
                    "-Coverflow-checks=yes",
                    "-Ccodegen-units=1",
                ])
                .arg(format!("-Copt-level={opt}"));
            if forge {
                command.arg(format!("-Zcodegen-backend={}", dll.display()));
            }
            command
                .arg("--extern")
                .arg(format!("observer={}", rlib.display()));
            assert_ok(
                &run(command.arg(&source).arg("-o").arg(&object)),
                "compile panic caller",
            );
            assert_ok(
                &run(Command::new(&linker)
                    .args([
                        "-m",
                        "aarch64elf",
                        "-Ttext=0x40000000",
                        "--entry=_start",
                        "--gc-sections",
                    ])
                    .arg(&startup_object)
                    .arg(&object)
                    .arg(&rlib)
                    .arg(core)
                    .arg(builtins)
                    .arg("-o")
                    .arg(&executable)),
                "link panic probe",
            );
            let output = run(Command::new(&qemu)
                .args(["-M", "virt", "-cpu", "cortex-a57", "-kernel"])
                .arg(&executable)
                .args([
                    "-nographic",
                    "-semihosting-config",
                    "enable=on,target=native",
                    "-monitor",
                    "none",
                    "-serial",
                    "none",
                    "-no-reboot",
                ]));
            assert_eq!(
                output.status.code(),
                Some(73),
                "O{opt} forge={forge}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
