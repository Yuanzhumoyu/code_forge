//! 与原生测试复用同一析构程序，双向跨 LLVM/Forge 边界，在 QEMU 上执行。
use super::*;

#[test]
fn drop_metadata_and_virtual_entry_cross_llvm_boundary() {
    let (Some(clang), Some(linker), Some(qemu)) = (tool("clang"), tool("ld.lld"), qemu_aarch64())
    else {
        eprintln!("SKIP: drop AArch64 execution needs clang, ld.lld and QEMU");
        return;
    };
    let dll = backend_dll();
    assert!(dll.is_file(), "build forge-rustc first");
    let rustc = forge_test_model::tools::find_program("RUSTC", "rustc").expect("测试编译器");
    let dir = workspace_root().join("target/drop-boundary/aarch64");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let builtins = &libraries.compiler_builtins.rlib;
    let source = dir.join("boundary.rs");
    let caller = dir.join("caller.rs");
    std::fs::write(&source, include_str!("../drop_boundary/library.rs")).unwrap();
    // panic 以独立退出码暴露；不得把错误析构后的断言退化成无法区分的死循环。
    std::fs::write(
        &caller,
        format!(
            r#"#![no_std]
{}
#[unsafe(no_mangle)] pub extern "C" fn forge_entry() -> u32 {{ probe() }}
unsafe extern "C" {{ fn failure() -> !; }}
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! {{ unsafe {{ failure() }} }}
"#,
            include_str!("../drop_boundary/probe.rs")
        ),
    )
    .unwrap();
    let startup = dir.join("start.s");
    let startup_object = dir.join("start.o");
    // LLVM 的 O0 聚合初始化需要 memcpy；这是完整字节复制，不是只为链接的空桩。
    std::fs::write(&startup, format!("{CORE_CRT0_S}\n{RUNTIME}")).unwrap();
    assert_ok(
        &run(Command::new(&clang)
            .arg("--target=aarch64-unknown-none")
            .arg("-c")
            .arg(&startup)
            .arg("-o")
            .arg(&startup_object)),
        "assemble drop startup",
    );
    for forge_library in [false, true] {
        for opt in [0, 2] {
            let rlib = dir.join(format!("libboundary-{forge_library}-{opt}.rlib"));
            let object = dir.join(format!("caller-{forge_library}-{opt}.o"));
            let executable = dir.join(format!("drop-{forge_library}-{opt}.elf"));
            let base = || {
                let mut command = libraries.rustc_command(&rustc);
                command
                    .current_dir(&dir)
                    .args([
                        "--edition=2024",
                        "--target=aarch64-unknown-none",
                        "-Cpanic=abort",
                        "-Ccodegen-units=1",
                    ])
                    .arg(format!("-Copt-level={opt}"));
                command
            };
            let mut lib = base();
            lib.args(["--crate-type=rlib", "--crate-name=boundary"]);
            if forge_library {
                lib.arg(format!("-Zcodegen-backend={}", dll.display()));
            }
            assert_ok(
                &run(lib.arg(&source).arg("-o").arg(&rlib)),
                "compile drop library",
            );
            let mut main = base();
            main.args(["--crate-type=lib", "--emit=obj"])
                .arg("--extern")
                .arg(format!("boundary={}", rlib.display()));
            if !forge_library {
                main.arg(format!("-Zcodegen-backend={}", dll.display()));
            }
            assert_ok(
                &run(main.arg(&caller).arg("-o").arg(&object)),
                "compile drop caller",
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
                "link drop probe",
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
                "O{opt} forge_library={forge_library}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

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
"#;
