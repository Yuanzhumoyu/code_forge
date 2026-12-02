//! ARMv8.0 执行原子读写和 CAS；启用 LSE 时以 CASAL 实现 CAS 及整数 RMW 重试，并验证全局和函数局部扩展边界。
use super::*;

#[test]
fn atomic_accesses_obey_global_and_local_aarch64_features() {
    let (Some(clang), Some(linker), Some(qemu)) = (tool("clang"), tool("ld.lld"), qemu_aarch64())
    else {
        eprintln!("SKIP: atomic AArch64 execution needs clang, ld.lld and QEMU");
        return;
    };
    let dll = backend_dll();
    assert!(dll.is_file(), "build forge-rustc first");
    let rustc = forge_test_model::tools::find_program("RUSTC", "rustc").expect("测试编译器");
    let dir = workspace_root().join("target/atomic-access/aarch64");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let builtins = &libraries.compiler_builtins.rlib;
    let source = dir.join("access.rs");
    let startup = dir.join("start.s");
    let startup_object = dir.join("start.o");
    std::fs::write(&source, SOURCE).unwrap();
    // volatile 浮点访问也在该基线 CPU 上运行，必须先启用 FP/SIMD。
    std::fs::write(&startup, CORE_CRT0_S).unwrap();
    assert_ok(
        &run(Command::new(&clang)
            .arg("--target=aarch64-unknown-none")
            .arg("-c")
            .arg(&startup)
            .arg("-o")
            .arg(&startup_object)),
        "assemble startup",
    );
    // 独立 LLVM 汇编 oracle，产物保留供机器编码回归核查。
    let oracle = dir.join("atomic.s");
    std::fs::write(&oracle, "ldarb w0, [x1]\nldarh w0, [x1]\nldar w0, [x1]\nldar x0, [x1]\nstlrb w0, [x1]\nstlrh w0, [x1]\nstlr w0, [x1]\nstlr x0, [x1]\ndmb ish\n").unwrap();
    assert_ok(
        &run(Command::new(&clang)
            .arg("--target=aarch64-unknown-none")
            .arg("-c")
            .arg(&oracle)
            .arg("-o")
            .arg(dir.join("atomic.o"))),
        "assemble atomic oracle",
    );
    // 同 crate 中带扩展的函数不得使相邻基线函数也获得扩展。
    let isolated = format!("{LOCAL_CAS_SOURCE}\n{PLAIN_CAS_SOURCE}");
    // 一个 sysroot 复用到读写基线、全局扩展和函数局部扩展；CPU 与请求保持一致。
    for (case, program, feature, cpu) in [
        ("access", SOURCE, "-lse", "cortex-a57"),
        (
            "volatile",
            super::volatile_access::SOURCE,
            "-lse",
            "cortex-a57",
        ),
        ("cas-baseline", WIDTH_CAS_SOURCE, "-lse", "cortex-a57"),
        ("cas-global", WIDTH_CAS_SOURCE, "+lse", "max"),
        ("cas-disabled", WIDTH_CAS_SOURCE, "+lse,-lse", "cortex-a57"),
        ("cas-rmw-global", CAS_RMW_SOURCE, "+lse", "max"),
        ("cas-local", LOCAL_CAS_SOURCE, "-lse", "max"),
        ("cas-isolated", isolated.as_str(), "-lse", "max"),
        (
            "cas-rmw-baseline",
            CAS_RMW_SOURCE,
            "+lse,-lse",
            "cortex-a57",
        ),
    ] {
        std::fs::write(&source, program).unwrap();
        for opt in [0, 2] {
            let object = dir.join(format!("{case}-o{opt}.o"));
            let executable = dir.join(format!("{case}-o{opt}.elf"));
            let compiled = run(libraries
                .rustc_command(&rustc)
                .current_dir(&dir)
                .arg(format!("-Zcodegen-backend={}", dll.display()))
                .args([
                    "--edition=2024",
                    "--target=aarch64-unknown-none",
                    "--crate-type=lib",
                    "--emit=obj",
                    "-C",
                    "panic=abort",
                    "-C",
                    "debug-assertions=off",
                    "-C",
                    &format!("opt-level={opt}"),
                ])
                .arg(format!("-Ctarget-feature={feature}"))
                .arg(&source)
                .arg("-o")
                .arg(&object));
            assert_ok(&compiled, &format!("compile {case} O{opt}"));
            if case == "cas-isolated" {
                // 两条函数在同一对象；分别反汇编符号，不能用整个文件是否含 CAS 判定泄漏。
                // 即便链接器随后回收了未调用的 plain_cas，这里仍要求它使用基线循环。
                let objdump = forge_test_model::tools::llvm("llvm-objdump");
                for (symbol, with_lse) in [("feature_cas", true), ("plain_cas", false)] {
                    let dump = run(Command::new(&objdump)
                        .arg("-d")
                        .arg("--mattr=+lse")
                        .arg(format!("--disassemble-symbols={symbol}"))
                        .arg(&object));
                    assert_ok(&dump, "disassemble feature boundary");
                    let text = String::from_utf8(dump.stdout).unwrap();
                    assert!(text.contains(&format!("<{symbol}>:")), "{text}");
                    assert_eq!(
                        text.split_whitespace().any(|s| s == "casal"),
                        with_lse,
                        "{text}"
                    );
                    assert_eq!(
                        text.split_whitespace().any(|s| s == "ldaxr"),
                        !with_lse,
                        "{text}"
                    );
                }
            }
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
                    .arg(core)
                    .arg(builtins)
                    .arg("-o")
                    .arg(&executable)),
                "link atomic probe",
            );
            let result = run(Command::new(&qemu)
                .args(["-M", "virt", "-cpu", cpu, "-kernel"])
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
                result.status.code(),
                Some(0),
                "AArch64 {case} O{opt}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}

// 直接 intrinsic 保证 O0 时原子指令位于带属性的函数里，不依赖 core 内联决策。
// CAS 必须返回旧值及准确的成功位；失败路径不能改写内存。
const LOCAL_CAS_SOURCE: &str = r#"
#![no_std]
#![feature(core_intrinsics)]
#![allow(internal_features)]
use core::intrinsics::{atomic_cxchg, AtomicOrdering};
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[target_feature(enable = "lse")]
#[unsafe(no_mangle)] #[inline(never)] unsafe fn feature_cas(value: &mut u32) -> u32 {
    let (old, ok) = unsafe { atomic_cxchg::<u32, {AtomicOrdering::Release}, {AtomicOrdering::Acquire}>(value, 7, 11) };
    if old != 7 || !ok { return 1; }
    let (old, ok) = unsafe { atomic_cxchg::<u32, {AtomicOrdering::SeqCst}, {AtomicOrdering::SeqCst}>(value, 7, 13) };
    if old != 11 || ok || *value != 11 { return 2; }
    0
}
#[unsafe(no_mangle)] pub extern "C" fn forge_entry(_: u32, _: u32) -> u32 {
    let mut value = 7; unsafe { feature_cas(&mut value) }
}
"#;

const PLAIN_CAS_SOURCE: &str = r#"
#[unsafe(no_mangle)] pub unsafe fn plain_cas(p: *mut u32) -> u32 {
    unsafe { atomic_cxchg::<u32, {AtomicOrdering::SeqCst}, {AtomicOrdering::Relaxed}>(p, 1, 2).0 }
}
"#;

// 以两侧哨兵区分窄访问与机器字访问；同时验证旧值、成功位和失败后内存。
const WIDTH_CAS_SOURCE: &str = r#"
#![no_std]
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
macro_rules! probe { ($name:ident, $atomic:ty, $ty:ty) => {
    #[inline(never)] fn $name(seed: $ty) -> bool {
        let a = seed | (1 << (<$ty>::BITS - 1)); let b = !a;
        let data = [<$atomic>::new(0x5a), <$atomic>::new(a), <$atomic>::new(0xa5)];
        let old = data[1].compare_exchange(a, b, Ordering::Release, Ordering::Acquire);
        let mismatch = data[1].compare_exchange(a, 0, Ordering::SeqCst, Ordering::SeqCst);
        old == Ok(a) && mismatch == Err(b) && data[1].load(Ordering::Relaxed) == b
            && data[0].load(Ordering::Relaxed) == 0x5a && data[2].load(Ordering::Relaxed) == 0xa5
    }
}; }
probe!(byte, AtomicU8, u8); probe!(half, AtomicU16, u16);
probe!(word, AtomicU32, u32); probe!(wide, AtomicU64, u64);
#[unsafe(no_mangle)] pub extern "C" fn forge_entry(a: u32, _: u32) -> u32 {
    if !byte(a as u8) { return 1; } if !half(a as u16) { return 2; }
    if !word(a) { return 3; } if !wide(a as u64) { return 4; } 0
}
"#;

const CAS_RMW_SOURCE: &str = r#"
#![no_std]
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[unsafe(no_mangle)] pub extern "C" fn forge_entry(a: u32, _: u32) -> u32 {
    let data = [AtomicU32::new(u32::MAX), AtomicU32::new(a), AtomicU32::new(u32::MAX)];
    if data[1].compare_exchange(a, 17, Ordering::Release, Ordering::Acquire) != Ok(a) { return 1; }
    if data[1].compare_exchange(19, 23, Ordering::SeqCst, Ordering::Acquire) != Err(17) { return 2; }
    if data[1].fetch_add(5, Ordering::SeqCst) != 17 { return 3; }
    if data[1].load(Ordering::Relaxed) != 22 { return 4; }
    if data[0].load(Ordering::Relaxed) != u32::MAX || data[2].load(Ordering::Relaxed) != u32::MAX { return 5; }
    let wide = AtomicU64::new(0x123456789abcdef0);
    if wide.fetch_xor(u64::MAX, Ordering::AcqRel) != 0x123456789abcdef0 { return 6; }
    if wide.load(Ordering::Relaxed) != 0xedcba9876543210f { return 7; }
    0
}
"#;

const SOURCE: &str = r#"
#![no_std]
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, AtomicPtr, Ordering, fence, compiler_fence};
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
macro_rules! probe { ($name:ident, $atomic:ty, $ty:ty) => {
    #[inline(never)] fn $name(value: $ty) -> bool {
        let data = [<$atomic>::new(<$ty>::MAX), <$atomic>::new(0), <$atomic>::new(<$ty>::MAX)];
        data[1].store(value, Ordering::SeqCst);
        data[1].load(Ordering::Acquire) == value && data[0].load(Ordering::Relaxed) == <$ty>::MAX && data[2].load(Ordering::Relaxed) == <$ty>::MAX
    }
}; }
probe!(u8_probe, AtomicU8, u8); probe!(u16_probe, AtomicU16, u16);
probe!(u32_probe, AtomicU32, u32); probe!(u64_probe, AtomicU64, u64); probe!(usize_probe, AtomicUsize, usize);
#[unsafe(no_mangle)] pub extern "C" fn forge_entry(a: u32, _: u32) -> u32 {
    if !u8_probe(a as u8) { return 1; }
    if !u16_probe((a as u16) | 0x8100) { return 2; }
    if !u32_probe(a | 0x81000000) { return 3; }
    if !u64_probe((a as u64) | 0x8100000000000000) { return 4; }
    if !usize_probe((a as usize) | 0x8100000000000000) { return 5; }
    let mut value = a as u8; let expected = &mut value as *mut u8;
    let pointer = AtomicPtr::new(core::ptr::null_mut());
    pointer.store(expected, Ordering::Release);
    if pointer.load(Ordering::Acquire) != expected { return 6; }
    fence(Ordering::SeqCst); compiler_fence(Ordering::Acquire); 0
}
"#;
