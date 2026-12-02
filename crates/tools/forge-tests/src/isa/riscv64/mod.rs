//! riscv64 runner：绑定 `riscv64::TargetMachine` + QEMU
//! 执行器，运行架构无关 JIT 集成矩阵。
//!
//! 结果通道范围由 QEMU 执行器声明；缺工具与能力缺口分别报告，不能退回
//! 本机执行 RISC-V 机器码，也不能把仅编译用例当作执行证据。

/// 运行全部矩阵用例；报告缺测，并要求至少一个用例真实执行。
#[test]
fn jit_matrix_riscv64() {
    use crate::jit_matrix::{Execution, Runner, report_execution, run_all};
    let runner = Runner {
        machine: code_forge::backend::riscv64::TargetMachine::new,
        // 此执行器显式使用 QEMU rv64 CPU；A 扩展仍须作为编译请求交付，
        // 不能让缺失扩展的通用请求无条件发出 LR／SC。
        options: code_forge::backend::CompileOptions::default()
            .with_target_features(code_forge::backend::TargetFeatures::from_names(["a"]).unwrap()),
        execution: if crate::exec::qemu::qemu_riscv64_path().is_some() {
            Execution::External(Box::new(crate::exec::executor::QemuRiscv64Executor))
        } else {
            Execution::Unavailable("未找到 QEMU riscv64".into())
        },
    };
    report_execution("riscv64", run_all(&runner));
}

// ─────────────────────── QEMU 直接执行冒烟 ───────────────────────
// （helpers 与测试仅在 test profile 编译，避免 lib 构建的 dead_code 警告）

#[cfg(test)]
mod smoke {
    fn execute(name: &str, run: impl FnOnce()) {
        crate::exec::evidence::with_tool(
            name,
            "qemu-system-riscv64",
            crate::exec::qemu::qemu_riscv64_path(),
            run,
        );
    }
    fn compile_binop(
        name: &str,
        build: impl FnOnce(
            &mut crate::prelude::FunctionBuilder,
            &[code_forge::prelude::Value],
        ) -> code_forge::prelude::Value,
    ) -> code_forge::backend::CompiledArtifact {
        use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
        b.switch_to_block(entry);
        let v = build(&mut b, &params);
        b.ret(&[v]);
        let func = b.finish().expect("build");
        code_forge::backend::CompileSession::new(code_forge::backend::riscv64::TargetMachine::new())
            .compile(&func)
            .expect("compile")
    }

    fn compile_const(name: &str, v: i64) -> code_forge::backend::CompiledArtifact {
        use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
        let sig = FunctionSignature::new(&[], &[TypeId::I64]);
        let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
        b.create_block_here();
        let c = b.constant(v);
        b.ret(&[c]);
        let func = b.finish().expect("build");
        code_forge::backend::CompileSession::new(code_forge::backend::riscv64::TargetMachine::new())
            .compile(&func)
            .expect("compile const")
    }

    #[test]
    fn qemu_exec_const42() {
        execute("qemu_exec_const42", || {
            let cf = compile_const("c42", 42);
            let code = crate::exec::qemu::exec_riscv64(&cf, &[]).unwrap();
            assert_eq!(code, 42, "QEMU const42 应返回 42");
        });
    }

    /// **浮点参数真执行**（LP64D：`fa0..fa3`）：编译 `fn(f64) -> i64 { fptosi(x) }`
    /// 并在 QEMU 上跑起来。这条守两件事——
    /// ① crt0 的浮点参数装载（`li a0` + `fmv.d.x fa{i}, a0`；funct7 口径写错会
    ///    变成非法指令 → QEMU 静默挂起，本条即红）；
    /// ② 生成器的浮点收参/转换路径（`fsgnj.d` 搬移 + `fcvt.l.d`）。
    /// 缺工具时记录 unavailable，不能以外层测试成功代替执行。
    #[test]
    fn qemu_exec_f64_arg() {
        use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
        execute("qemu_exec_f64_arg", || {
            let sig = FunctionSignature::new(&[(TypeId::F64, "x")], &[TypeId::I64]);
            let mut b = FunctionBuilder::new("f64_arg", TypeContext::new(), sig);
            let (entry, params) = b.create_block_with_params(&[(TypeId::F64, "x")]);
            b.switch_to_block(entry);
            let v = b.fptosi(params[0], TypeId::I64);
            b.ret(&[v]);
            let func = b.finish().expect("build");
            let cf = code_forge::backend::CompileSession::new(
                code_forge::backend::riscv64::TargetMachine::new(),
            )
            .compile(&func)
            .expect("compile f64 arg");
            let got = crate::exec::qemu::exec_riscv64_f64_args(&cf, &[42.0f64.to_bits()])
                .unwrap_or_else(|e| panic!("qemu exec f64 arg: {e}"));
            assert_eq!(got, 42, "f64 参数 42.0 应经 fa0 送达并转成 i64 42");
        });
    }

    /// 单精度对照独立交付执行记录，避免 f64 通过替代 f32 的验证。
    #[test]
    fn qemu_exec_f32_arg() {
        use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
        execute("qemu_exec_f32_arg", || {
            let sig32 = FunctionSignature::new(&[(TypeId::F32, "x")], &[TypeId::I32]);
            let mut b32 = FunctionBuilder::new("f32_arg", TypeContext::new(), sig32);
            let (e32, p32) = b32.create_block_with_params(&[(TypeId::F32, "x")]);
            b32.switch_to_block(e32);
            let v32 = b32.fptosi(p32[0], TypeId::I32);
            b32.ret(&[v32]);
            let f32f = b32.finish().expect("build32");
            let cf32 = code_forge::backend::CompileSession::new(
                code_forge::backend::riscv64::TargetMachine::new(),
            )
            .compile(&f32f)
            .expect("compile f32 arg");
            let got32 = crate::exec::qemu::exec_riscv64_f32_args(&cf32, &[7.0f32.to_bits()])
                .unwrap_or_else(|e| panic!("qemu exec f32 arg: {e}"));
            assert_eq!(got32, 7, "f32 参数 7.0 应经 fa0 送达并转成 i32 7");
        });
    }

    /// 参数化加法实际执行；完整 UART 结果已消除旧退出码传值限制。
    #[test]
    fn qemu_exec_add() {
        execute("qemu_exec_add", || {
            let cf = compile_binop("add", |b, p| b.iadd(p[0], p[1]));
            for (a, b, expected) in [(20u64, 22u64, 42u64), (u64::MAX, 2, 1)] {
                assert_eq!(
                    crate::exec::qemu::exec_riscv64(&cf, &[a, b]).unwrap(),
                    expected
                );
            }
        });
    }

    /// 参数化减乘实际执行，检查完整负数结果。
    #[test]
    fn qemu_exec_sub_mul() {
        execute("qemu_exec_sub_mul", || {
            let cf = compile_binop("sub_mul", |b, p| {
                let five = b.constant(5i64);
                let three = b.constant(3i64);
                let d = b.isub(p[0], five);
                b.imul(d, three)
            });
            for (input, expected) in [(19u64, 42u64), (4, (-3i64) as u64)] {
                assert_eq!(
                    crate::exec::qemu::exec_riscv64(&cf, &[input, 0]).unwrap(),
                    expected
                );
            }
        });
    }
}
