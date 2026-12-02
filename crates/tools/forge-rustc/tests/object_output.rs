//! `--emit=obj -o <path>` 必须真的写出那个路径（v27 M6 回归守卫）。
//!
//! ## 为什么值得一条独立测试
//!
//! 自定义 `CodegenBackend` **不走** `rustc_codegen_ssa::back::write` 的
//! `copy_if_one_unit`——那一步才是"把 CGU 临时对象复制到用户 `-o`"的地方。
//! 我们只把对象写在自己的固定名下并报给 rustc，于是 `-o` **静默不生效**：
//! 编译"成功"，用户要的文件却不存在。实测（修之前）：
//!
//! ```text
//! rustc -Zcodegen-backend=… --emit=obj -o honored.obj → 只得到 forge_codegen_output.o
//! rustc（LLVM 后端）            --emit=obj -o honored_llvm.obj → 得到 honored_llvm.obj
//! ```
//!
//! 这一类"看起来成功、产物在别处"最容易浪费排查时间（所有反汇编对拍都会先卡在这里），
//! 因此覆盖以下交付契约：
//!
//! 1. **`-o <具体文件>`** ⇒ 该文件存在、非空，且目录里**不留**我们自己的临时对象；
//! 2. **`--out-dir`（没点名文件）** ⇒ 固定名 `forge_codegen_output.o` 仍在
//!    （确定性与数据符号两类测试按这个前缀认产物）。
//! 3. 多 CGU 与 global_asm 的组成对象全部进入请求输出；stdout 字节也能独立链接。
//! 4. 同时请求 obj/link 时，链接结束后用户对象仍存在。

use std::path::{Path, PathBuf};
use std::process::Command;

// 两个方向的跨组成对象引用：Rust 调 asm，再由 asm 调 Rust；数据指针带非零 addend。
// LLVM 调用者只链接用户指定的对象，不能碰巧从残留的 global_asm.o 中补齐符号。
#[cfg(windows)]
#[test]
fn emitted_object_contains_assembly_and_survives_simultaneous_link() {
    let dll = backend_dll();
    let root = dll.parent().unwrap().parent().unwrap();
    let dir = root.join("object-output-composed");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("composed.rs");
    std::fs::write(
        &source,
        r#"
#![no_std]
mod leaf {
    #[unsafe(no_mangle)]
    pub extern "C" fn rust_leaf() -> u64 { 41 }
}
unsafe extern "C" { fn asm_entry() -> u64; static asm_ptr: *const u64; }
#[unsafe(no_mangle)]
pub extern "C" fn rust_entry() -> u64 { unsafe { asm_entry() } }
#[unsafe(no_mangle)]
pub extern "C" fn data_entry() -> u64 { unsafe { *asm_ptr } }
core::arch::global_asm!(
    ".text", ".globl asm_entry", "asm_entry:",
    "sub rsp, 40", "call rust_leaf", "add rsp, 40", "add rax, 1", "ret",
    ".data", ".p2align 3", "asm_values:", ".quad 13, 73",
    ".globl asm_ptr", "asm_ptr:", ".quad asm_values + 8",
);
"#,
    )
    .unwrap();
    let object = dir.join("complete.obj");
    // -o 会让 rustc 把 CGU 数重置为 1；用 --emit=obj=路径，并验证实际的计划数，
    // 防止只有一个 CGU 的夹具碰巧通过“合并所有对象”的断言。
    let emit = format!("--emit=obj={}", object.display());
    let stderr = compile(
        &dll,
        &source,
        &["--crate-type=lib", "-C", "codegen-units=4", &emit],
    );
    assert!(stderr.contains("plan#1"), "夹具未生成多个 CGU：{stderr}");
    let stdout = compile_output(
        &dll,
        &source,
        &["--crate-type=lib", "-C", "codegen-units=4", "--emit=obj=-"],
    );
    assert!(String::from_utf8_lossy(&stdout.stderr).contains("plan#1"));
    let stdout_obj = dir.join("stdout.obj");
    // 按字节保存 stdout；若混入日志、编码转换或只输出首个 CGU，下面的独立链接会失败。
    std::fs::write(&stdout_obj, stdout.stdout).unwrap();
    let caller = dir.join("caller.rs");
    std::fs::write(
        &caller,
        r#"
#![no_std]
#![no_main]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { ExitProcess(101) } }
unsafe extern "system" { fn ExitProcess(code: u32) -> !; }
unsafe extern "C" { fn rust_entry() -> u64; fn asm_entry() -> u64; fn data_entry() -> u64; }
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! {
    let ok = unsafe { rust_entry() == 42 && asm_entry() == 42 && data_entry() == 73 };
    unsafe { ExitProcess(if ok { 42 } else { 1 }) }
}
"#,
    )
    .unwrap();
    for (label, object) in [("file", &object), ("stdout", &stdout_obj)] {
        let exe = dir.join(format!("caller-{label}.exe"));
        let out = Command::new("rustc").arg(&caller).args(["--edition=2024", "-C", "panic=abort"])
        .args(["-C", &format!("link-arg={}", object.display()), "-C",
            "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib"])
        .arg("-o").arg(&exe).output().unwrap();
        assert!(
            out.status.success(),
            "LLVM link failed: {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(42));
    }

    // 同时链接时私有对象必须存活到链接结束，用户请求保留的对象不能被链接清理删除。
    let linked = dir.join("both.exe");
    let both_obj = dir.join("both.obj");
    let combined_src = dir.join("both.rs");
    let library = std::fs::read_to_string(&source).unwrap();
    let caller_text = std::fs::read_to_string(&caller).unwrap();
    // 独立混链已在上面验证；此处把定义放回当前 crate，让 --emit=obj,link 同时
    // 消费同一份代码/汇编产物。两个 Forge 库的运行时归属由 link_runtime 测试覆盖。
    // 同名 extern 声明与 Rust 定义不能同处一个命名空间，放入独立模块后保留导出名。
    std::fs::write(
        &combined_src,
        format!(
            "{caller_text}\nmod definitions {{ {} }}",
            library.trim_start_matches("\n#![no_std]\n")
        ),
    )
    .unwrap();
    let emit = format!(
        "--emit=obj={},link={}",
        both_obj.display(),
        linked.display()
    );
    compile(
        &dll,
        &combined_src,
        &[
            &emit,
            "-C",
            "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib",
        ],
    );
    assert!(both_obj.is_file());
    assert_eq!(Command::new(&linked).status().unwrap().code(), Some(42));
}

const SRC: &str = r#"
#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}

#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> i32 {
    42
}
"#;

fn backend_dll() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace 根可解析");
    root.join("target").join("debug").join("forge_rustc.dll")
}

/// 编一次对象，返回 rustc 的 stderr（失败时用于断言信息）。
fn compile(dll: &Path, src: &Path, extra: &[&str]) -> String {
    String::from_utf8_lossy(&compile_output(dll, src, extra).stderr).into_owned()
}

fn compile_output(dll: &Path, src: &Path, extra: &[&str]) -> std::process::Output {
    let out = Command::new("rustc")
        .current_dir(src.parent().unwrap())
        .env("FORGE_TRACE_CGU", "1")
        .arg(format!("-Zcodegen-backend={}", dll.display()))
        .args(["-Z", "threads=1"])
        .args(["-C", "panic=abort"])
        .args(["--edition", "2024"])
        .args(["--target", "x86_64-pc-windows-msvc"])
        .args(extra)
        .arg(src)
        .output()
        .expect("启动 rustc");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "编译失败：{}\n{stderr}", out.status);
    out
}

#[test]
fn emit_obj_honours_explicit_output_path() {
    let dll = backend_dll();
    assert!(dll.is_file(), "找不到后端 dylib：{}", dll.display());

    let dir = std::env::temp_dir().join("forge_rustc_obj_out");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let src = dir.join("probe.rs");
    std::fs::write(&src, SRC).expect("写源文件");

    // ① 点名的具体文件：必须存在，且我们自己的固定名**不留**。
    let want = dir.join("named_output.obj");
    compile(
        &dll,
        &src,
        &["--emit=obj", "-o", want.to_str().expect("路径可转字符串")],
    );
    assert!(
        want.is_file(),
        "`-o {}` 没有生效——这是自定义后端漏掉 copy_if_one_unit 的老毛病",
        want.display()
    );
    let n = std::fs::metadata(&want).expect("读产物元数据").len();
    assert!(n > 0, "`-o` 产出的对象是空文件");
    let stray = dir.join("forge_codegen_output.o");
    assert!(
        !stray.is_file(),
        "点名了具体输出文件时不该再留下 `{}`",
        stray.display()
    );

    // ② `--out-dir` 形态：固定名仍在（测试与工具按它认产物）。
    let outdir = dir.join("od");
    std::fs::create_dir_all(&outdir).expect("建 out-dir");
    compile(
        &dll,
        &src,
        &[
            "--crate-type",
            "lib",
            "--emit=obj",
            "--out-dir",
            outdir.to_str().expect("路径可转字符串"),
        ],
    );
    assert!(
        outdir.join("forge_codegen_output.o").is_file(),
        "`--out-dir` 形态下固定名对象不见了：测试/工具都按这个前缀认产物"
    );
}
