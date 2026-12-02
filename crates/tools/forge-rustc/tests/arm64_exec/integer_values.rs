//! 与 Windows 使用相同源程序，由独立 LLVM 观察者在 AArch64 上核对整数语义。
use super::*;

#[test]
fn integer_values_keep_source_width_under_qemu() {
    run_fixture(
        "integer-values",
        include_str!("../integer_values/library.rs"),
        include_str!("../integer_values/probe.rs"),
    );
}

#[test]
fn numeric_conversions_under_qemu() {
    run_fixture(
        "float-values",
        include_str!("../float_values/library.rs"),
        include_str!("../float_values/probe.rs"),
    );
}

#[test]
fn crc32_register_updates_under_qemu() {
    run_fixture(
        "crc32-registers",
        include_str!("crc_library.rs"),
        include_str!("crc_probe.rs"),
    );
}

fn run_fixture(name: &str, library_source: &str, probe: &str) {
    let (Some(clang), Some(linker), Some(qemu)) = (tool("clang"), tool("ld.lld"), qemu_aarch64())
    else {
        eprintln!("SKIP: integer AArch64 execution needs clang, ld.lld and QEMU");
        return;
    };
    let dll = backend_dll();
    assert!(dll.is_file(), "build forge-rustc first");
    let rustc = forge_test_model::tools::find_program("RUSTC", "rustc").expect("测试编译器");
    let dir = workspace_root().join(format!("target/{name}/aarch64"));
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let builtins = &libraries.compiler_builtins.rlib;
    let source = dir.join("values.rs");
    let caller = dir.join("caller.rs");
    std::fs::write(&source, library_source).unwrap();
    std::fs::write(
        &caller,
        format!(
            r#"#![no_std]
{}
#[unsafe(no_mangle)] pub extern "C" fn forge_entry() -> u32 {{ probe() }}
unsafe extern "C" {{ fn failure() -> !; }}
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! {{ unsafe {{ failure() }} }}
"#,
            probe
        ),
    )
    .unwrap();
    let startup = dir.join("start.s");
    let startup_object = dir.join("start.o");
    let script = dir.join("memory.ld");
    std::fs::write(&script, MEMORY).unwrap();
    std::fs::write(&startup, format!("{STARTUP}\n{RUNTIME}")).unwrap();
    assert_ok(
        &run(Command::new(&clang)
            .arg("--target=aarch64-unknown-none")
            .arg("-c")
            .arg(&startup)
            .arg("-o")
            .arg(&startup_object)),
        "assemble integer startup",
    );
    for opt in [0, 2] {
        let object = dir.join(format!("values-{opt}.o"));
        let observer = dir.join(format!("caller-{opt}.o"));
        let executable = dir.join(format!("values-{opt}.elf"));
        let base = || {
            let mut command = libraries.rustc_command(&rustc);
            command.current_dir(&dir).args([
                "--edition=2024",
                "--target=aarch64-unknown-none",
                "--crate-type=lib",
                "--emit=obj",
                "-Cpanic=abort",
                "-Coverflow-checks=off",
                "-Ccodegen-units=1",
            ]);
            command
        };
        assert_ok(
            &run(base()
                .arg(format!("-Copt-level={opt}"))
                .arg(format!("-Zcodegen-backend={}", dll.display()))
                .arg(&source)
                .arg("-o")
                .arg(&object)),
            "compile integer operations",
        );
        assert_ok(
            &run(base()
                .arg("-Copt-level=2")
                .arg(&caller)
                .arg("-o")
                .arg(&observer)),
            "compile LLVM integer observer",
        );
        assert_ok(
            &run(Command::new(&linker)
                .args(["-m", "aarch64elf", "--gc-sections", "-T"])
                .arg(&script)
                .arg(&startup_object)
                .arg(&object)
                .arg(&observer)
                .arg(core)
                .arg(builtins)
                .arg("-o")
                .arg(&executable)),
            "link integer probe",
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
            Some(0),
            "O{opt}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

// 这是 QEMU virt 板的测试内存图，不是生产后端的指针／栈布局。O0 整数夹具
// 可超过 1 MiB；栈必须由链接器放在全部分配段之后，不能固定到代码中间。
const MEMORY: &str = r#"
ENTRY(_start)
MEMORY { ram (rwx) : ORIGIN = 0x40000000, LENGTH = 128M }
SECTIONS {
    .text : { *(.text .text.*) } > ram
    .rodata : { *(.rodata .rodata.*) *(.eh_frame .eh_frame.*) } > ram
    .data : { *(.data .data.*) *(.got .got.*) } > ram
    .bss (NOLOAD) : { *(.bss .bss.*) *(COMMON) } > ram
    .stack (NOLOAD) : ALIGN(16) { . += 1M; __stack_top = .; } > ram
}
"#;

const STARTUP: &str = r#"
.text
.global _start
_start:
    mrs x9, cpacr_el1
    orr x9, x9, #0x300000
    msr cpacr_el1, x9
    isb
    ldr x9, =__stack_top
    mov sp, x9
    bl forge_entry
    sub sp, sp, #16
    movz x2, #2, lsl #16
    movk x2, #0x26
    str x2, [sp]
    str x0, [sp, #8]
    mov x1, sp
    mov x0, #0x18
    hlt #0xf000
"#;

// 裸机运行时按字节完成真实复制/填充；LLVM 可以把数组初始化和比较优化为 libc 调用。
const RUNTIME: &str = r#"
.global failure
failure:
    mov x0, #99
    sub sp, sp, #16
    movz x2, #2, lsl #16
    movk x2, #0x26
    str x2, [sp]
    str x0, [sp, #8]
    mov x1, sp
    mov x0, #0x18
    hlt #0xf000
.global memcpy
memcpy:
    mov x3, x0
    cbz x2, 2f
1:
    ldrb w4, [x1], #1
    strb w4, [x3], #1
    subs x2, x2, #1
    b.ne 1b
2:
    ret
.global memset
memset:
    mov x3, x0
    cbz x2, 2f
1:
    strb w1, [x3], #1
    subs x2, x2, #1
    b.ne 1b
2:
    ret
.global memcmp
memcmp:
    cbz x2, 2f
1:
    ldrb w3, [x0], #1
    ldrb w4, [x1], #1
    subs w3, w3, w4
    b.ne 3f
    subs x2, x2, #1
    b.ne 1b
2:
    mov w3, #0
3:
    mov w0, w3
    ret
"#;
