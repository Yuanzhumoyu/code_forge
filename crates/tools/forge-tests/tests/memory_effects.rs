//! 原 A01 的真实机器语义：相离、部分覆盖、未知偏移及调用期间的可观察读取。
#[cfg(all(windows, target_arch = "x86_64"))]
use code_forge::backend::x86;
use code_forge::backend::{
    CompileOptions, CompileSession, CompiledModule, TargetMachine, arm64, riscv64,
};
use code_forge::prelude::*;
#[cfg(all(windows, target_arch = "x86_64"))]
use std::sync::Arc;

const SOURCE: &str = r#"
define private i64 @observe(ptr %p) {
entry:
    %value = load volatile i64, ptr %p
    ret i64 %value
}
define i64 @disjoint(i64 %a, i64 %b) {
entry:
    %slot = alloca [2 x i64], align 16
    %next = getelementptr i8, ptr %slot, i64 8
    store i64 %a, ptr %slot
    store i64 %b, ptr %next
    %x = load i64, ptr %slot
    %y = load i64, ptr %next
    %result = xor i64 %x, %y
    ret i64 %result
}
define i64 @partial(i64 %a, i64 %b) {
entry:
    %slot = alloca i64, align 16
    store i64 %a, ptr %slot
    %byte = trunc i64 %b to i8
    store i8 %byte, ptr %slot
    %result = load i64, ptr %slot
    ret i64 %result
}
define i64 @unknown(i64 %offset, i64 %b) {
entry:
    %slot = alloca [2 x i64], align 16
    %next = getelementptr i8, ptr %slot, i64 8
    store i64 1234605616436508552, ptr %slot
    store i64 0, ptr %next
    %address = getelementptr i8, ptr %slot, i64 %offset
    store i64 %b, ptr %address
    %result = load i64, ptr %slot
    ret i64 %result
}
define i64 @between(i64 %a, i64 %b) {
entry:
    %slot = alloca i64, align 16
    store i64 %a, ptr %slot
    %observed = call i64 @observe(ptr %slot)
    store i64 %b, ptr %slot
    %current = load i64, ptr %slot
    %result = xor i64 %observed, %current
    ret i64 %result
}
define i64 @volatile(i64 %a, i64 %b) {
entry:
    %slot = alloca i64, align 16
    store volatile i64 %a, ptr %slot
    %observed = load volatile i64, ptr %slot
    store volatile i64 %b, ptr %slot
    %current = load volatile i64, ptr %slot
    %result = xor i64 %observed, %current
    ret i64 %result
}
define i64 @complete(i64 %a, i64 %b) {
entry:
    %slot = alloca i64, align 16
    store i64 %a, ptr %slot
    store i64 %b, ptr %slot
    %result = load i64, ptr %slot
    ret i64 %result
}

define i64 @atomic(i64 %a, i64 %b) {
entry:
    %slot = alloca i64, align 16
    store atomic i64 %a, ptr %slot release, align 8
    %observed = load atomic i64, ptr %slot acquire, align 8
    fence seq_cst
    store atomic i64 %b, ptr %slot seq_cst, align 8
    %current = load atomic i64, ptr %slot seq_cst, align 8
    %result = xor i64 %observed, %current
    ret i64 %result
}
"#;

type Executor = fn(&CompiledModule, &str, &[u64]) -> Result<u64, String>;

fn verify<M: TargetMachine>(machine: fn() -> M, execute: Executor) {
    let mut source = SOURCE.to_owned();
    for bits in [8, 16, 32, 64] {
        for (order, load, store) in [
            ("unordered", "unordered", "unordered"),
            ("monotonic", "monotonic", "monotonic"),
            ("acquire_release", "acquire", "release"),
            ("seq_cst", "seq_cst", "seq_cst"),
        ] {
            let narrow = if bits == 64 {
                "%value = add i64 %b, 0".to_owned()
            } else {
                format!("%value = trunc i64 %b to i{bits}")
            };
            let widen = if bits == 64 {
                "%observed = add i64 %read, 0".to_owned()
            } else {
                format!("%observed = zext i{bits} %read to i64")
            };
            source.push_str(&format!(
                r#"
define i64 @atomic{bits}_{order}(i64 %a, i64 %b) {{
entry:
    %slot = alloca i64, align 16
    store i64 %a, ptr %slot
    {narrow}
    store atomic i{bits} %value, ptr %slot {store}, align 8
    %read = load atomic i{bits}, ptr %slot {load}, align 8
    {widen}
    %current = load i64, ptr %slot
    %result = add i64 %current, %observed
    ret i64 %result
}}
"#
            ));
        }
    }
    let source = forge_ir_llvm_parser::parse_module(&source).unwrap();
    let mut executions = 0;
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let compiled = CompileSession::new(machine())
            .with_options(options)
            .compile_module(&source)
            .unwrap();
        for (a, b) in [
            (0, 0),
            (17, 25),
            (0x1122_3344_5566_7788, 0xfedc_ba98_7654_3210),
            (u64::MAX, 1),
        ] {
            for (entry, expected) in [
                ("disjoint", a ^ b),
                ("partial", (a & !255) | (b & 255)),
                ("between", a ^ b),
                ("volatile", a ^ b),
                ("complete", b),
                ("atomic", a ^ b),
            ] {
                assert_eq!(
                    execute(&compiled, entry, &[a, b]).unwrap(),
                    expected,
                    "{entry} a={a:#x} b={b:#x}"
                );
                executions += 1;
            }
            for (offset, expected) in [(0, b), (8, 0x1122_3344_5566_7788)] {
                assert_eq!(
                    execute(&compiled, "unknown", &[offset, b]).unwrap(),
                    expected
                );
                executions += 1;
            }
            // 窄原子不能覆盖相邻字节；返回值同时依赖精确原子读取与最终完整字节。
            // 单客体执行验证值及访问范围，跨线程排序另由独立指令与优化模型回归约束。
            for bits in [8, 16, 32, 64] {
                let mask = u64::MAX >> (64 - bits);
                let expected = ((a & !mask) | (b & mask)).wrapping_add(b & mask);
                for order in ["unordered", "monotonic", "acquire_release", "seq_cst"] {
                    let entry = format!("atomic{bits}_{order}");
                    assert_eq!(
                        execute(&compiled, &entry, &[a, b]).unwrap(),
                        expected,
                        "{entry} a={a:#x} b={b:#x}"
                    );
                    executions += 1;
                }
            }
        }
    }
    assert_eq!(executions, 192);
    eprintln!("memory effects: {executions} machine executions");
}

#[test]
fn memory_effects_guest_aarch64() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("内存语义验收需要 qemu-system-aarch64");
    verify(
        arm64::TargetMachine::new,
        forge_tests::exec::qemu_aarch64::exec_aarch64_module,
    );
}

#[test]
fn memory_effects_guest_riscv64() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("内存语义验收需要 qemu-system-riscv64");
    verify(
        riscv64::TargetMachine::new,
        forge_tests::exec::qemu::exec_riscv64_module,
    );
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn memory_effects_native() {
    verify(x86::TargetMachine::new, |module, entry, args| {
        forge_tests::exec::executor::NativeExecutor::execute_modules(
            Arc::new(code_forge::backend::CompileContext::new(
                Arc::new(x86::TargetMachine::new()),
                CompileOptions::off(),
            )),
            &[module],
            0,
            entry,
            args,
        )
    });
}
