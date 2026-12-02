//! 实际 QEMU 进程验证返回载荷，不以协议单测或编译成功代替机器码执行。
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
#[path = "common/asm_targets.rs"]
mod asm_targets;

fn result_bits(
    target: &dyn forge_tests::asm::targets::AssemblyTarget,
    executor: &dyn Executor,
    exec_code: CodeExecutor,
) {
    // 第一整数参数恰好与返回寄存器相同；ret 直接把 crt0 装入的位模式交回传输层。
    let function = target.assemble("ret").unwrap();
    // 独立汇编没有源码签名，直接交付裸代码，不虚构 CompiledModule。
    let module = [(0, function.clone())];
    assert_eq!(executor.integer_result_range(), i64::MIN..=i64::MAX);
    for bits in [
        0,
        1,
        255,
        256,
        65535,
        65536,
        0xff00_0a0d_8765_4321,
        i64::MIN as u64,
        u64::MAX,
    ] {
        assert_eq!(
            executor.exec_code(&function, &[bits]).unwrap(),
            bits,
            "{}: {bits:#018x}",
            executor.name()
        );
        let result = exec_code(&module, 0, &[bits]);
        assert_eq!(result.unwrap(), bits);
    }
}

type CodeExecutor =
    fn(&[(u32, code_forge::backend::CompiledFunction)], u32, &[u64]) -> Result<u64, String>;

fn float_argument_bits(
    target: &dyn forge_tests::asm::targets::AssemblyTarget,
    executor: &dyn Executor,
    source: &str,
) {
    let function = target.assemble(source).unwrap();
    // 显式机器指令将浮点参数位模式搬到整数返回寄存器，验证参数模式不改变返回通道。
    for bits in [(-65536.25f64).to_bits(), 0xff00_0a0d_8765_4321] {
        assert_eq!(
            executor.exec_code_f64_args(&function, &[bits]).unwrap(),
            bits
        );
    }
}

#[test]
fn aarch64_serial_result_preserves_all_bits() {
    result_bits(
        asm_targets::aarch64().as_ref(),
        &QemuAarch64Executor,
        forge_tests::exec::qemu_aarch64::exec_aarch64_code,
    );
}

#[test]
fn riscv64_serial_result_preserves_all_bits() {
    result_bits(
        asm_targets::riscv64().as_ref(),
        &QemuRiscv64Executor,
        forge_tests::exec::qemu::exec_riscv64_code,
    );
}

#[test]
fn aarch64_float_arguments_preserve_integer_result_bits() {
    float_argument_bits(
        asm_targets::aarch64().as_ref(),
        &QemuAarch64Executor,
        "fmov x0, d0\nret",
    );
}

#[test]
fn riscv64_float_arguments_preserve_integer_result_bits() {
    float_argument_bits(
        asm_targets::riscv64().as_ref(),
        &QemuRiscv64Executor,
        "fmv.x.d a0, fa0\nret",
    );
}

#[test]
fn riscv64_startup_preserves_all_integer_argument_registers() {
    let target = asm_targets::riscv64();
    let args: Vec<_> = (0..8).map(|i| 0xf123_4567_89ab_cde0 + i).collect();
    // 逐个返回八个不同载荷，确保后四个参数没有被截断或被 li64 暂存寄存器覆盖。
    for (i, &expected) in args.iter().enumerate() {
        let code = target.assemble(&format!("addi a0, a{i}, 0\nret")).unwrap();
        assert_eq!(
            QemuRiscv64Executor.exec_code(&code, &args).unwrap(),
            expected
        );
    }
    let code = target.assemble("ret").unwrap();
    let error = QemuRiscv64Executor.exec_code(&code, &[0; 9]).unwrap_err();
    assert!(error.contains("at most 8 register arguments"), "{error}");
}

#[test]
fn riscv64_startup_preserves_all_float_argument_registers() {
    let target = asm_targets::riscv64();
    let args: Vec<_> = (0..8).map(|i| 0xfff8_0a0d_8765_4300 + i).collect();
    // 这是位模式搬运，不做浮点运算；NaN 载荷同样必须完整跨过启动通道。
    for (i, &expected) in args.iter().enumerate() {
        let code = target.assemble(&format!("fmv.x.d a0, fa{i}\nret")).unwrap();
        assert_eq!(
            QemuRiscv64Executor
                .exec_code_f64_args(&code, &args)
                .unwrap(),
            expected
        );
    }
}

fn float_result_bits(
    target: &dyn forge_tests::asm::targets::AssemblyTarget,
    executor: &dyn Executor,
    program: fn(u64) -> String,
) {
    assert!(executor.supports_f64_result());
    for bits in [
        0,
        0x8000_0000_0000_0000, // 负零
        1,                     // 最小次正规数
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        42.5f64.to_bits(),
        (-65536.25f64).to_bits(),
        0x7fef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000, // 正负无穷
        0xfff0_0000_0000_0000,
        0x7ff8_0a0d_8765_4321, // 带非零载荷的安静 NaN
        0xfff8_0a0d_8765_4321,
        0x7ff0_0000_0000_0001, // 信号 NaN：搬运不能执行数值运算或安静化
        0xfff0_0000_0000_0001,
    ] {
        // 从真实汇编产生客体函数，不复用 crt0 的立即数或返回指令生成器。
        let function = target.assemble(&program(bits)).unwrap();
        let value = executor.exec_code_f64(&function).unwrap();
        assert_eq!(value.to_bits(), bits, "{}: {bits:#018x}", executor.name());
        // 同一函数将整数返回设为不同值，防止默认读取整数寄存器仍偶然通过。
        assert_eq!(executor.exec_code(&function, &[]).unwrap(), 17);
    }
}

#[test]
fn aarch64_float_result_preserves_all_bits() {
    float_result_bits(
        asm_targets::aarch64().as_ref(),
        &QemuAarch64Executor,
        |bits| {
            format!(
                "movz x9, #{}, lsl #48\nmovk x9, #{}, lsl #32\nmovk x9, #{}, lsl #16\n\
             movk x9, #{}\nfmov d0, x9\nmovz x0, #17\nret",
                bits >> 48,
                (bits >> 32) & 0xffff,
                (bits >> 16) & 0xffff,
                bits & 0xffff,
            )
        },
    );
}

#[test]
fn riscv64_float_result_preserves_all_bits() {
    float_result_bits(
        asm_targets::riscv64().as_ref(),
        &QemuRiscv64Executor,
        |bits| {
            let mut source = "addi t1, zero, 0\n".to_owned();
            // 逐字节移入，避免依赖执行器的 RV64 有符号立即数拆分算法。
            for byte in bits.to_be_bytes() {
                use std::fmt::Write;
                writeln!(source, "slli t1, t1, 8\nori t1, t1, {byte}").unwrap();
            }
            source.push_str("fmv.d.x fa0, t1\naddi a0, zero, 17\nret");
            source
        },
    );
}
