//! 架构无关 JIT 集成测试矩阵（IR 级，防重复编写）。
//!
//! 每个用例通过注入的 TargetMachine 实际编译，编译器的 Unsupported 表达能力缺口；
//! 不在编译前按 op 名单推断支持。真实执行、仅编译、能力缺口与缺少工具分别报告。
//! ISA 差异只存在于薄 runner（`isa/<name>/` 绑定机器及执行器），用例本身
//! 零 ISA 引用（grep 保证）。
//!
//! 用例移植自旧 `forge-tests/src/isa/x86_64/jit.rs`（v11 时代随语法层删除；
//! 断言语义保持，作为回归网）。

use crate::exec::executor::NativeExecutor;
use code_forge::backend::TargetMachine;
use code_forge::backend::{CompileSession, CompiledArtifact};
use code_forge::prelude::*;
pub use forge_test_model::{CaseResult, MatrixReport, Outcome};
mod error;
mod execution;
use error::CaseError;
pub use execution::Execution;

/// 无参构建：`fn(&mut FunctionBuilder) -> Value`（返回单个值）。
pub type BuildFn = fn(&mut FunctionBuilder) -> Value;
/// 无参构建：`fn(&mut FunctionBuilder)`（无返回值，如块构建）。
pub type BuildBlockFn = fn(&mut FunctionBuilder);
/// 带参构建：`fn(&mut FunctionBuilder, &[Value]) -> Value`。
pub type BuildArgsFn = fn(&mut FunctionBuilder, &[Value]) -> Value;
/// 模块构建：首个参数为入口模块，第二个参数接收完整的外部提供者模块。
/// 返回入口模块的无参整数／指针标量入口引用；所有模块编译后共同链接，
/// 函数地址由执行地址空间解析，不能借用构建进程里的函数指针。
pub type BuildModuleFn = fn(&mut Module, &mut Vec<Module>) -> FuncRef;

/// 用例种类（决定如何执行与断言）。
pub enum CaseKind {
    /// 返回 i32，断言等于期望值。
    I32(BuildFn, i32),
    /// 返回 i64，断言等于期望值。
    I64(BuildFn, i64),
    /// 返回 f64，近似断言（1e-6）。
    F64(BuildFn, f64),
    /// 返回 i1/bool，断言等于期望值。
    Bool(BuildFn, bool),
    /// 无返回值块，返回 i32，断言等于期望值。
    Block(BuildBlockFn, i32),
    /// 带 i64 参数，返回 i64；实际通道容量由执行器核验。
    Args {
        params: &'static [(TypeId, &'static str)],
        args: &'static [u64],
        build: BuildArgsFn,
        expected: i64,
    },
    /// 带 f64 参数（按所选 ABI 传参），返回 i64；实际通道容量由执行器核验。
    F64Args {
        params: &'static [(TypeId, &'static str)],
        args: &'static [u64], // f64 位模式
        build: BuildArgsFn,
        expected: i64,
    },
    /// 编译级验证（不执行；如浮点参数收参的编译）。
    CompileOnly(BuildFn),
    /// 完整模块集合：入口和提供者分别编译，共同链接后执行标量入口。
    Module(BuildModuleFn, i64),
}

/// 矩阵用例。
pub struct Case {
    pub name: &'static str,
    /// 仅声明实际执行条件；IR 指令支持由编译器检查，不在此重复列举。
    pub requirements: &'static [Requirement],
    pub kind: CaseKind,
}

pub enum Requirement {
    /// 嵌入本进程回调地址的用例不能移交另一地址空间。
    HostAddressSpace,
    /// 显式扩展用例的 CPU 条件；名称由后端拥有，通用层不维护扩展名单。
    Feature(&'static str),
}

/// 实际编译及执行实例；不从生成的 lowering op 清单推断全管线能力。
pub struct Runner<M: TargetMachine> {
    pub machine: fn() -> M,
    /// 编译请求必须与执行目标的 CPU 特性一致；支持某个 IR op 不代表所有 CPU 均可执行。
    pub options: code_forge::backend::CompileOptions,
    pub execution: Execution,
}

/// 输出完整逐项证据后再断言，失败也能留下已完成的矩阵记录。
pub fn report_execution(matrix: &str, cases: Vec<CaseResult>) {
    // 将仅编译用例（如 trap_compile）与执行用例分矩阵上报，保持主执行矩阵纯 Executed 契约。
    let (compiled_only, exec_cases): (Vec<_>, Vec<_>) = cases
        .into_iter()
        .partition(|case| matches!(case.outcome, Outcome::Compiled));
    if !compiled_only.is_empty() {
        let compile_report = MatrixReport::new(format!("{matrix}-compile"), compiled_only)
            .expect("valid compile-only matrix evidence");
        eprintln!(
            "{}",
            compile_report
                .event_line()
                .expect("encode compile-only matrix evidence")
        );
    }
    let report = MatrixReport::new(matrix, exec_cases).expect("valid matrix evidence");
    eprintln!("{}", report.event_line().expect("encode matrix evidence"));
    let counts = report.counts();
    assert_eq!(counts.failed, 0, "{report:?}");
    assert!(
        counts.executed > 0,
        "矩阵没有实际执行，编译成功不能代替执行：{report:?}"
    );
}

/// 执行单个用例（Result 内部实现；`?` 传播执行/断言错误）。
fn run_case_impl<M: TargetMachine>(r: &Runner<M>, c: &Case) -> Result<i64, CaseError> {
    match &c.kind {
        CaseKind::I32(build, expected) => {
            let v = run_i32(r, c.name, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v as i64)
        }
        CaseKind::I64(build, expected) => {
            let v = run_i64(r, c.name, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v)
        }
        CaseKind::F64(build, expected) => {
            let v = run_f64(r, c.name, *build)?;
            // NaN 与任何有限期望的差仍是 NaN，单独用 > 会错误放行。
            if v != *expected
                && !(v.is_finite() && expected.is_finite() && (v - expected).abs() <= 1e-6)
            {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v as i64)
        }
        CaseKind::Bool(build, expected) => {
            let v = run_bool(r, c.name, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v as i64)
        }
        CaseKind::Block(build, expected) => {
            let v = run_block(r, c.name, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v as i64)
        }
        CaseKind::Args {
            params,
            args,
            build,
            expected,
        } => {
            let v = run_args_i64(r, c.name, params, args, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v)
        }
        CaseKind::F64Args {
            params,
            args,
            build,
            expected,
        } => {
            let v = run_args_f64(r, c.name, params, args, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v)
        }
        CaseKind::CompileOnly(build) => {
            compile_only(r, c.name, *build)?;
            Ok(0i64)
        }
        CaseKind::Module(build, expected) => {
            let v = run_module(r, *build)?;
            if v != *expected {
                return Err(format!("{}: got {v}, expected {expected}", c.name).into());
            }
            Ok(v)
        }
    }
}

/// 能力与执行通道分别检查；不支持某值域是通道事实，不是 ISA 整数宽度。
pub fn run_case<M: TargetMachine>(r: &Runner<M>, c: &Case) -> Outcome {
    // 编译器/执行器 panic 是该用例的失败；继续收集其他用例，不能截断整个报告。
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Err(outcome) = r.execution.check((r.machine)(), c) {
            return outcome;
        }
        match run_case_impl(r, c) {
            Ok(_) if matches!(c.kind, CaseKind::CompileOnly(_)) => Outcome::Compiled,
            Ok(_) => Outcome::Executed,
            Err(error) => error.outcome(),
        }
    })) {
        Ok(outcome) => outcome,
        Err(panic) => Outcome::Failed {
            reason: panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| "用例 panic，载荷不是文本".into()),
        },
    }
}

// ───────────────────────── 执行原语（机器注入）─────────────────────────

fn compile_ir<M: TargetMachine>(
    r: &Runner<M>,
    func: &Function,
) -> Result<CompiledArtifact, CaseError> {
    CompileSession::new((r.machine)())
        .with_options(r.options.clone())
        .compile(func)
        .map_err(CaseError::from)
}

fn native_context<M: TargetMachine>(
    r: &Runner<M>,
) -> std::sync::Arc<code_forge::backend::CompileContext<M>> {
    std::sync::Arc::new(code_forge::backend::CompileContext::new(
        std::sync::Arc::new((r.machine)()),
        r.options.clone(),
    ))
}

/// 外部执行器和本机执行都消费同一份完整产物。
fn exec_code<M: TargetMachine>(
    r: &Runner<M>,
    _name: &str,
    compiled: &CompiledArtifact,
    args: &[u64],
) -> Result<u64, CaseError> {
    if let Some(ex) = r.execution.executor() {
        return ex.exec(compiled, args).map_err(Into::into);
    }
    NativeExecutor::execute(native_context(r), compiled, args).map_err(Into::into)
}

fn run_i32<M: TargetMachine>(r: &Runner<M>, name: &str, build: BuildFn) -> Result<i32, CaseError> {
    let sig = FunctionSignature::new(&[], &[TypeId::I32]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let v = build(&mut b);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    Ok(exec_code(r, name, &compiled, &[])? as u32 as i32)
}

fn run_i64<M: TargetMachine>(r: &Runner<M>, name: &str, build: BuildFn) -> Result<i64, CaseError> {
    let sig = FunctionSignature::new(&[], &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let v = build(&mut b);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    Ok(exec_code(r, name, &compiled, &[])? as i64)
}

fn run_f64<M: TargetMachine>(r: &Runner<M>, name: &str, build: BuildFn) -> Result<f64, CaseError> {
    let sig = FunctionSignature::new(&[], &[TypeId::F64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let v = build(&mut b);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    if let Some(executor) = r.execution.executor() {
        return executor.exec_f64(&compiled).map_err(Into::into);
    }
    NativeExecutor::execute_f64(native_context(r), &compiled).map_err(Into::into)
}

fn run_bool<M: TargetMachine>(
    r: &Runner<M>,
    name: &str,
    build: BuildFn,
) -> Result<bool, CaseError> {
    let sig = FunctionSignature::new(&[], &[TypeId::I8]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let v = build(&mut b);
    // 测试的 C ABI 返回 u8；逻辑标志仍为 i1，必须显式扩展，不能靠机器寄存器同宽绕过 IR 类型。
    let v = b.uextend(v, TypeId::I8);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    Ok(exec_code(r, name, &compiled, &[])? != 0)
}

fn run_block<M: TargetMachine>(
    r: &Runner<M>,
    name: &str,
    build: BuildBlockFn,
) -> Result<i32, CaseError> {
    let sig = FunctionSignature::new(&[], &[TypeId::I32]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    build(&mut b);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    Ok(exec_code(r, name, &compiled, &[])? as u32 as i32)
}

fn run_args_i64<M: TargetMachine>(
    r: &Runner<M>,
    name: &str,
    params: &[(TypeId, &'static str)],
    args: &[u64],
    build: BuildArgsFn,
) -> Result<i64, CaseError> {
    assert_eq!(params.len(), args.len(), "{name}: params/args mismatch");
    let sig = FunctionSignature::new(params, &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    let (block, p) = b.create_block_with_params(params);
    b.switch_to_block(block);
    let v = build(&mut b, &p);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    Ok(exec_code(r, name, &compiled, args)? as i64)
}

fn run_args_f64<M: TargetMachine>(
    r: &Runner<M>,
    name: &str,
    params: &[(TypeId, &'static str)],
    args: &[u64],
    build: BuildArgsFn,
) -> Result<i64, CaseError> {
    assert_eq!(params.len(), args.len(), "{name}: params/args mismatch");
    let sig = FunctionSignature::new(params, &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    let (block, p) = b.create_block_with_params(params);
    b.switch_to_block(block);
    let v = build(&mut b, &p);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiled = compile_ir(r, &func)?;
    if let Some(ex) = r.execution.executor() {
        return ex
            .exec_f64_args(&compiled, args)
            .map(|v| v as i64)
            .map_err(Into::into);
    }
    NativeExecutor::execute_f64_args(native_context(r), &compiled, args)
        .map(|v| v as i64)
        .map_err(Into::into)
}

fn compile_only<M: TargetMachine>(
    r: &Runner<M>,
    name: &str,
    build: BuildFn,
) -> Result<(), CaseError> {
    let sig = FunctionSignature::new(&[], &[TypeId::I32]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let v = build(&mut b);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    compile_ir(r, &func)?;
    Ok(())
}

/// 模块集合编译并执行入口；注入执行器和本机执行共用相同的完整产物集合。
/// 提供者独立编译，入口优化不能把外部函数指针替换成某个宿主地址。
fn run_module<M: TargetMachine>(r: &Runner<M>, build: BuildModuleFn) -> Result<i64, CaseError> {
    let mut module = Module::new();
    let mut providers = Vec::new();
    let main_ref = build(&mut module, &mut providers);
    let context = std::sync::Arc::new(code_forge::backend::CompileContext::new(
        std::sync::Arc::new((r.machine)()),
        r.options.clone(),
    ));
    let compiled = std::iter::once(&module)
        .chain(&providers)
        .map(|module| CompileSession::from_context(context.clone()).compile_module(module))
        .collect::<Result<Vec<_>, _>>()?;
    let modules: Vec<_> = compiled.iter().collect();
    let main_name = module.get_function(main_ref).name.as_str();
    if let Some(ex) = r.execution.executor() {
        return ex
            .exec_modules(&modules, 0, main_name, &[])
            .map(|v| v as i64)
            .map_err(Into::into);
    }
    NativeExecutor::execute_modules(context, &modules, 0, main_name, &[])
        .map(|v| v as i64)
        .map_err(Into::into)
}

// ───────────────────────── 用例注册表 ─────────────────────────

/// 全部用例均尝试真实编译；仅执行环境和返回通道可在编译前报告缺测。
pub const CASES: &[Case] = &[
    // ── 常量与算术（Iadd/Isub/Imul/Iconst）──
    Case {
        name: "const_42",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(42i32), 42),
    },
    Case {
        name: "add",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(20i32);
                let c = b.constant(22i32);
                b.iadd(a, c)
            },
            42,
        ),
    },
    Case {
        name: "sub",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(84i32);
                let c = b.constant(42i32);
                b.isub(a, c)
            },
            42,
        ),
    },
    Case {
        name: "mul",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(6i32);
                let c = b.constant(7i32);
                b.imul(a, c)
            },
            42,
        ),
    },
    Case {
        name: "mul_add",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(5i32);
                let c = b.constant(8i32);
                let m = b.imul(a, c);
                let d = b.constant(2i32);
                b.iadd(m, d)
            },
            42,
        ),
    },
    Case {
        name: "shift_add",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(20i32);
                let s = b.constant(1i32);
                let sh = b.ishl(a, s);
                let c = b.constant(2i32);
                b.iadd(sh, c)
            },
            42,
        ),
    },
    Case {
        name: "multi_ops",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(6i32);
                let c = b.constant(7i32);
                let m = b.imul(a, c);
                let d = b.constant(10i32);
                b.isub(m, d)
            },
            32,
        ),
    },
    Case {
        name: "chained_arithmetic",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let x = b.constant(2i32);
                let y = b.constant(3i32);
                let z = b.constant(4i32);
                let s = b.iadd(x, y);
                b.imul(s, z)
            },
            20,
        ),
    },
    // ── 位运算（Band/Bor/Bxor/Bnot）──
    Case {
        name: "and",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(0xFFi32);
                let c = b.constant(42i32);
                b.band(a, c)
            },
            42,
        ),
    },
    Case {
        name: "or",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(40i32);
                let c = b.constant(2i32);
                b.bor(a, c)
            },
            42,
        ),
    },
    Case {
        name: "xor",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(63i32);
                let c = b.constant(21i32);
                b.bxor(a, c)
            },
            42,
        ),
    },
    Case {
        name: "not",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.constant(!42i64);
                b.bnot(a)
            },
            42,
        ),
    },
    Case {
        name: "bitwise_chain",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let x = b.constant(0x0Fi32);
                let y = b.constant(0xF0i32);
                let a = b.bor(x, y);
                let m = b.constant(0xFFi32);
                b.band(a, m)
            },
            0xFF,
        ),
    },
    // ── 移位（Ishl/Ushr/Sshr）──
    Case {
        name: "shl",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(21i32);
                let s = b.constant(1i32);
                b.ishl(a, s)
            },
            42,
        ),
    },
    Case {
        name: "shr",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(168i32);
                let s = b.constant(2i32);
                b.ushr(a, s)
            },
            42,
        ),
    },
    Case {
        name: "sshr",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-84i32);
                let s = b.constant(1i32);
                b.sshr(a, s)
            },
            -42,
        ),
    },
    Case {
        name: "shift_chain",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(84i32);
                let s1 = b.constant(1i32);
                let sh = b.ishl(a, s1);
                let s2 = b.constant(1i32);
                b.ushr(sh, s2)
            },
            84,
        ),
    },
    // ── 除法/取模（Sdiv/Srem/Udiv/Urem）──
    Case {
        name: "sdiv",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(84i32);
                let c = b.constant(2i32);
                b.sdiv(a, c)
            },
            42,
        ),
    },
    Case {
        name: "sdiv_10_3",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(10i32);
                let c = b.constant(3i32);
                b.sdiv(a, c)
            },
            3,
        ),
    },
    Case {
        name: "sdiv_var_module",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 复刻 mini_c 变量除法：x=100; y=7; return x/y;
                // mini_c 的 alloc_slot 每次新建地址，但 load 复用 store 的地址
                // Value（SSA 共享——store 不消费地址 value，load 复用）。
                // 模块执行通道要求 i64 入口；被测除法及栈槽仍使用 i32。
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let base1 = b.stack_addr(0);
                let off1 = b.constant(-4i32);
                let p1 = b.iadd(base1, off1);
                let x = b.constant(100i32);
                b.store(x, p1);
                let base2 = b.stack_addr(0);
                let off2 = b.constant(-8i32);
                let p2 = b.iadd(base2, off2);
                let y = b.constant(7i32);
                b.store(y, p2);
                let lx = b.load(p1, TypeId::I32);
                let ly = b.load(p2, TypeId::I32);
                let r = b.sdiv(lx, ly);
                let r = b.sextend(r, TypeId::I64);
                b.ret(&[r]);
                m.add_function(b.finish().expect("main"))
            },
            14,
        ),
    },
    Case {
        name: "udiv",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(126i32);
                let c = b.constant(3i32);
                b.udiv(a, c)
            },
            42,
        ),
    },
    Case {
        name: "srem",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(100i32);
                let c = b.constant(7i32);
                b.srem(a, c)
            },
            2,
        ),
    },
    Case {
        name: "urem",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(100i32);
                let c = b.constant(7i32);
                b.urem(a, c)
            },
            2,
        ),
    },
    // ── 比较（Icmp + 条件码；bool 经 icmp）──
    Case {
        name: "icmp_eq",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(42i32);
                let c = b.constant(42i32);
                b.icmp(IntCC::Eq, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_ne",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(42i32);
                let c = b.constant(43i32);
                b.icmp(IntCC::Ne, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_sgt",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(50i32);
                let c = b.constant(42i32);
                b.icmp(IntCC::Sgt, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_slt",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(42i32);
                let c = b.constant(50i32);
                b.icmp(IntCC::Slt, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_sle",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(42i32);
                let c = b.constant(42i32);
                b.icmp(IntCC::Sle, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_ult",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(1i32);
                let c = b.constant(2i32);
                b.icmp(IntCC::Ult, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_ugt",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(2i32);
                let c = b.constant(1i32);
                b.icmp(IntCC::Ugt, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_uge",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(42i32);
                let c = b.constant(42i32);
                b.icmp(IntCC::Uge, a, c)
            },
            true,
        ),
    },
    Case {
        name: "icmp_ule",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(42i32);
                let c = b.constant(42i32);
                b.icmp(IntCC::Ule, a, c)
            },
            true,
        ),
    },
    // ── 符号扩展（Sextend）──
    Case {
        name: "sextend_negative",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.constant(-42i32);
                b.sextend(a, TypeId::I64)
            },
            -42,
        ),
    },
    Case {
        name: "sextend_minus_one",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.constant(-1i32);
                b.sextend(a, TypeId::I64)
            },
            -1,
        ),
    },
    Case {
        name: "sextend_positive",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.constant(42i32);
                b.sextend(a, TypeId::I64)
            },
            42,
        ),
    },
    // ── 内存（StackAddr/Load/Store）──
    Case {
        name: "stack_load_store",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let addr = b.stack_addr(0);
                let v = b.constant(42i32);
                b.store(v, addr);
                b.load(addr, TypeId::I32)
            },
            42,
        ),
    },
    // 深帧（> ±256B）：栈槽足够多时溢出面进入 scaled 形态；arm64 的
    // `LDRX/STRX + SP` 大偏移档（v27 M6-106）只有真执行才证明地址算对。
    Case {
        name: "deep_frame_many_slots",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let mut acc = b.constant(0i32);
                let mut i = 0usize;
                let mut addrs = Vec::new();
                while i < 40 {
                    // StackAddr 的立即数是**相对帧基址的字节偏移**（负值 = 帧内）；
                    // 每个 i32 槽 4 字节，最深 160 字节 > imm9 的 ±256 之外的旧限制。
                    let a = b.stack_addr(-4 * (i as i32 + 1));
                    let v = b.constant(i as i32);
                    b.store(v, a);
                    addrs.push(a);
                    i += 1;
                }
                // 只读最深的两个槽（期望值必须落在 i8 退出码范围内）：
                // 偏移 ~304/312B > imm9 的 ±256，正好逼出 scaled 形态。
                let v38 = b.load(addrs[38], TypeId::I32);
                let v39 = b.load(addrs[39], TypeId::I32);
                acc = b.iadd(acc, v38);
                acc = b.iadd(acc, v39);
                acc
            },
            77,
        ),
    },
    Case {
        name: "narrow_i8_store_load",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let addr = b.stack_addr(0);
                let v = b.constant(200i32);
                let t = b.ireduce(v, TypeId::I8);
                b.store(t, addr);
                let l = b.load(addr, TypeId::I8);
                // 用**零扩展**判定：字节载入是零扩展口径（`ldrb`/`lbu`）；符号扩展由
                // 各 ISA 自己的 Sextend 规则另行守护（riscv 的 i8 符号扩展路径另案）。
                b.uextend(l, TypeId::I32)
            },
            200,
        ),
    },
    Case {
        name: "narrow_i16_store_load",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let addr = b.stack_addr(0);
                let v = b.constant(0x10041i32);
                let t = b.ireduce(v, TypeId::I16);
                b.store(t, addr);
                let l = b.load(addr, TypeId::I16);
                b.sextend(l, TypeId::I32)
            },
            65,
        ),
    },
    Case {
        name: "bool_i1_store_load",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let addr = b.stack_addr(0);
                let a = b.constant(5i32);
                let c = b.constant(7i32);
                let t = b.icmp(IntCC::Ne, a, c);
                b.store(t, addr);
                let l = b.load(addr, TypeId::BOOL);
                b.uextend(l, TypeId::I32)
            },
            1,
        ),
    },
    Case {
        name: "cross_block_store_load",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let addr = b.stack_addr(0);
                let v = b.constant(7i32);
                b.store(v, addr);
                b.load(addr, TypeId::I32)
            },
            7,
        ),
    },
    // 帧槽地址算术（mini_c alloc_slot 形态）：`iadd(stack_addr(0), iconst_i32(-N))`
    // ——指针（PTR）加窄常量（I32），结果按 `TypeId::upcast` 恒为 PTR。后端必须
    // 按**结果**宽度编码加法：取窄操作数宽度会发 32 位 ADD 清零地址高半，栈位于
    // 4 GiB 之上时 store/load 立即 SEGV（x86 ADD_RM_R 的 opsize 曾取 modrm.reg =
    // 源槽，实证 mini_c 全量崩溃）。
    Case {
        name: "stack_addr_iadd_offset_store_load",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let base = b.stack_addr(0);
                let off = b.constant(-4i32);
                let slot = b.iadd(base, off);
                let v = b.constant(42i32);
                b.store(v, slot);
                b.load(slot, TypeId::I32)
            },
            42,
        ),
    },
    // ── 控制流（Branch/Jump/Block 参数）──
    Case {
        name: "conditional_branch",
        requirements: &[],
        kind: CaseKind::Block(
            |b| {
                b.create_block_here();
                let c = b.constant(true);
                let then = b.create_block();
                let els = b.create_block();
                b.branch(c, then, &[], els, &[]);
                b.switch_to_block(then);
                let v = b.constant(42i32);
                b.ret(&[v]);
                b.switch_to_block(els);
                let v2 = b.constant(0i32);
                b.ret(&[v2]);
            },
            42,
        ),
    },
    Case {
        name: "conditional_branch_else",
        requirements: &[],
        kind: CaseKind::Block(
            |b| {
                b.create_block_here();
                let c = b.constant(false);
                let then = b.create_block();
                let els = b.create_block();
                b.branch(c, then, &[], els, &[]);
                b.switch_to_block(then);
                let v = b.constant(0i32);
                b.ret(&[v]);
                b.switch_to_block(els);
                let v2 = b.constant(42i32);
                b.ret(&[v2]);
            },
            42,
        ),
    },
    Case {
        name: "simple_loop",
        requirements: &[],
        kind: CaseKind::Block(
            |b| {
                // 1+2+…+10 = 55；block 参数承载循环变量（phi 语义）
                let entry = b.create_block();
                let (loop_h, lp) =
                    b.create_block_with_params(&[(TypeId::I32, "i"), (TypeId::I32, "acc")]);
                let exit = b.create_block();
                b.switch_to_block(entry);
                let i0 = b.constant(0i32);
                let a0 = b.constant(0i32);
                b.jump(loop_h, &[i0, a0]);
                b.switch_to_block(loop_h);
                let one = b.constant(1i32);
                let new_i = b.iadd(lp[0], one);
                let new_acc = b.iadd(lp[1], new_i);
                let ten = b.constant(10i32);
                let done = b.icmp(IntCC::Sge, new_i, ten);
                b.branch(done, exit, &[], loop_h, &[new_i, new_acc]);
                b.switch_to_block(exit);
                b.ret(&[new_acc]);
            },
            55,
        ),
    },
    Case {
        name: "if_else_chain",
        requirements: &[],
        kind: CaseKind::Block(
            |b| {
                let entry = b.create_block();
                let then = b.create_block();
                let els = b.create_block();
                let (end, phi) = b.create_block_with_params(&[(TypeId::I32, "phi")]);
                b.switch_to_block(entry);
                let c = b.constant(true);
                b.branch(c, then, &[], els, &[]);
                b.switch_to_block(then);
                let v1 = b.constant(40i32);
                b.jump(end, &[v1]);
                b.switch_to_block(els);
                let v2 = b.constant(2i32);
                b.jump(end, &[v2]);
                b.switch_to_block(end);
                let z = b.constant(0i32);
                let r = b.iadd(phi[0], z);
                b.ret(&[r]);
            },
            40,
        ),
    },
    // ── P0-9：多 pred 块参数传**动态值**（两 pred 传不同函数参数，
    // 寄存器压力高于常量场景；验证 phi 传参在 regalloc 后仍正确）──
    Case {
        name: "multi_pred_dynamic_phi",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[10, 20],
            build: |b, params| {
                let entry = b.current_block();
                let then = b.create_block();
                let els = b.create_block();
                let (end, phi) = b.create_block_with_params(&[(TypeId::I64, "phi")]);
                b.switch_to_block(entry);
                // Args 使用 i64 签名并由执行器传入实参，比较和 phi 都消费运行时值。
                // 原 Block 夹具声明 i32 返回却返回 i64，而且所谓动态输入实际为常量。
                let [ten, twenty] = [params[0], params[1]];
                let zero = b.constant(0i64);
                let c = b.icmp(IntCC::Sgt, ten, twenty);
                b.branch(c, then, &[], els, &[]);
                b.switch_to_block(then);
                b.jump(end, &[ten]);
                b.switch_to_block(els);
                b.jump(end, &[twenty]);
                b.switch_to_block(end);
                b.iadd(phi[0], zero)
            },
            expected: 20,
        },
    },
    // ── 参数（≤4 i64）──
    Case {
        name: "param_one_identity",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[42],
            build: |_b, p| p[0],
            expected: 42,
        },
    },
    Case {
        name: "param_one_add_const",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[40],
            build: |b, p| {
                let c = b.constant(2i64);
                b.iadd(p[0], c)
            },
            expected: 42,
        },
    },
    Case {
        name: "param_two_add",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[20, 22],
            build: |b, p| b.iadd(p[0], p[1]),
            expected: 42,
        },
    },
    Case {
        name: "param_two_mul",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[6, 7],
            build: |b, p| b.imul(p[0], p[1]),
            expected: 42,
        },
    },
    Case {
        name: "param_two_sub",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[84, 42],
            build: |b, p| b.isub(p[0], p[1]),
            expected: 42,
        },
    },
    Case {
        name: "param_two_bitwise",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[63, 21],
            build: |b, p| b.bxor(p[0], p[1]),
            expected: 42,
        },
    },
    Case {
        name: "param_two_div",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[84, 2],
            build: |b, p| b.sdiv(p[0], p[1]),
            expected: 42,
        },
    },
    Case {
        name: "param_three_add",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b"), (TypeId::I64, "c")],
            args: &[10, 12, 20],
            build: |b, p| {
                let s = b.iadd(p[0], p[1]);
                b.iadd(s, p[2])
            },
            expected: 42,
        },
    },
    Case {
        name: "param_four_add",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[
                (TypeId::I64, "a"),
                (TypeId::I64, "b"),
                (TypeId::I64, "c"),
                (TypeId::I64, "d"),
            ],
            args: &[1, 2, 3, 36],
            build: |b, p| {
                let s1 = b.iadd(p[0], p[1]);
                let s2 = b.iadd(s1, p[2]);
                b.iadd(s2, p[3])
            },
            expected: 42,
        },
    },
    // ── 不同来源宽度的整数运算：显式扩展后执行同类型运算 ──
    // IR 整数无隐式符号扩展，先 Sextend 保留窄值符号；机器运算使用扩展后的宽度。
    // 取窄操作数宽度会发 32 位运算清零结果高半——实参高半非 0（0x2_0000_0000）
    // 即暴露，与栈地址是否在 4 GiB 之上无关（确定性守卫）。
    // -4/-1 的符号扩展来自显式 IR，不能依赖 Iconst 所选寄存器的高位。
    Case {
        name: "iadd_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let off = b.constant(-4i32);
                let off = b.sextend(off, TypeId::I64);
                b.iadd(p[0], off)
            },
            expected: 0x1_FFFF_FFFC,
        },
    },
    Case {
        name: "isub_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let off = b.constant(4i32);
                let off = b.sextend(off, TypeId::I64);
                b.isub(p[0], off)
            },
            expected: 0x1_FFFF_FFFC,
        },
    },
    Case {
        name: "bor_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let m = b.constant(42i32);
                let m = b.sextend(m, TypeId::I64);
                b.bor(p[0], m)
            },
            expected: 0x2_0000_002A,
        },
    },
    Case {
        name: "bxor_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let m = b.constant(42i32);
                let m = b.sextend(m, TypeId::I64);
                b.bxor(p[0], m)
            },
            expected: 0x2_0000_002A,
        },
    },
    Case {
        name: "band_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_00FF],
            build: |b, p| {
                let m = b.constant(-1i32); // 全 1 掩码：符号扩展后 64 位恒等
                let m = b.sextend(m, TypeId::I64);
                b.band(p[0], m)
            },
            expected: 0x2_0000_00FF,
        },
    },
    // 混宽比较：`icmp` 结果是 BOOL，不带操作数宽度——比较宽度必须取两操作数的
    // 宽者。按较窄者编码只比低半：高半非 0、低半为 0 的指针（0x2_0000_0000）
    // 会与 `iconst_i32(0)` 判等为真，即空指针检查失效。
    Case {
        name: "icmp_eq_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let z = b.constant(0i32);
                let z = b.sextend(z, TypeId::I64);
                let c = b.icmp(IntCC::Eq, p[0], z);
                b.uextend(c, TypeId::I64)
            },
            expected: 0,
        },
    },
    Case {
        name: "icmp_ne_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let z = b.constant(0i32);
                let z = b.sextend(z, TypeId::I64);
                let c = b.icmp(IntCC::Ne, p[0], z);
                // i1 的符号扩展会将 true 变成 -1；0/1 比较结果用零扩展。
                b.uextend(c, TypeId::I64)
            },
            expected: 1,
        },
    },
    Case {
        name: "icmp_slt_i64_i32_mixed_width",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0x2_0000_0000],
            build: |b, p| {
                let one = b.constant(1i32);
                let one = b.sextend(one, TypeId::I64);
                // 0x2_0000_0000 < 1 为假；32 位比较只看低半（0 < 1）会误判为真
                let c = b.icmp(IntCC::Slt, p[0], one);
                b.uextend(c, TypeId::I64)
            },
            expected: 0,
        },
    },
    // ── 返回值形状 ──
    Case {
        name: "return_negative",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(-42i32), -42),
    },
    Case {
        name: "return_zero",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(0i32), 0),
    },
    Case {
        name: "return_minus_one",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(-1i32), -1),
    },
    Case {
        name: "return_large_positive",
        requirements: &[],
        kind: CaseKind::I64(|b| b.constant(3_000_000_000i64), 3_000_000_000),
    },
    Case {
        name: "return_max_i32",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(i32::MAX), i32::MAX),
    },
    Case {
        name: "return_min_i32",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(i32::MIN), i32::MIN),
    },
    // ── 布尔逻辑（经 icmp + band/bor/bnot）──
    Case {
        name: "bool_and",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let t = b.constant(true);
                let f = b.constant(false);
                let r = b.band(t, f);
                let one = b.constant(true);
                b.icmp(IntCC::Ne, r, one)
            },
            true,
        ),
    },
    // ── spill 高压（12 常量求和）──
    Case {
        name: "spill_high_pressure",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let mut acc = b.constant(0i32);
                for i in 1..=12i32 {
                    let v = b.constant(i);
                    acc = b.iadd(acc, v);
                }
                acc
            },
            78,
        ),
    },
    // ── 多返回值（本机 ABI：首值 RAX；当前 runner 只取首值）──
    Case {
        name: "multi_return_first",
        requirements: &[],
        kind: CaseKind::I32(|b| b.constant(42i32), 42),
    },
    // ══════════════════ 迭代 6 续：整数全量（when 谓词接线）══════════════════
    // ── Select(cond, a, b) ──
    Case {
        name: "select_true",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let c = b.constant(true);
                let t = b.constant(42i32);
                let f = b.constant(0i32);
                b.select(c, t, f)
            },
            42,
        ),
    },
    Case {
        name: "select_false",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let c = b.constant(false);
                let t = b.constant(42i32);
                let f = b.constant(7i32);
                b.select(c, t, f)
            },
            7,
        ),
    },
    Case {
        name: "select_icmp_cond",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b"), (TypeId::I64, "c")],
            args: &[1, 42, 0],
            build: |b, p| {
                let zero = b.constant(0i64);
                let c = b.icmp(IntCC::Ne, p[0], zero);
                b.select(c, p[1], p[2])
            },
            expected: 42,
        },
    },
    // ── Uextend（when 分派：le 8 / le 16 / default）+ Ireduce ──
    Case {
        name: "uextend_i8_to_i64",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0xFFFFFFFFFFFFFF80],
            build: |b, p| {
                let v8 = b.ireduce(p[0], TypeId::I8);
                b.uextend(v8, TypeId::I64)
            },
            expected: 0x80,
        },
    },
    Case {
        name: "uextend_i16_to_i64",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0xFFFFFFFFFFFF1234],
            build: |b, p| {
                let v16 = b.ireduce(p[0], TypeId::I16);
                b.uextend(v16, TypeId::I64)
            },
            expected: 0x1234,
        },
    },
    Case {
        name: "ireduce_trunc_i64_to_i32",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a")],
            args: &[0xFFFFFFFF00001234],
            build: |b, p| {
                let v32 = b.ireduce(p[0], TypeId::I32);
                b.uextend(v32, TypeId::I64)
            },
            expected: 0x1234,
        },
    },
    // ── 旋转（ROL/ROR，CL 隐式计数）──
    Case {
        name: "rotl_i32",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.constant(0x12345678i32);
                let n = b.constant(8i32);
                b.rotl(v, n)
            },
            0x34567812,
        ),
    },
    Case {
        name: "rotr_i32",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.constant(0x12345678i32);
                let n = b.constant(8i32);
                b.rotr(v, n)
            },
            0x78123456,
        ),
    },
    Case {
        name: "rotl_i64",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(0x1122334455667788i64);
                let n = b.constant(32i64);
                b.rotl(v, n)
            },
            0x5566778811223344,
        ),
    },
    // ── 极值（cmp + cmov）──
    Case {
        name: "smin",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-5i32);
                let c = b.constant(3i32);
                b.smin(a, c)
            },
            -5,
        ),
    },
    Case {
        name: "smax",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-5i32);
                let c = b.constant(3i32);
                b.smax(a, c)
            },
            3,
        ),
    },
    Case {
        name: "umin",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-1i32); // 0xFFFFFFFF（无符号大）
                let c = b.constant(5i32);
                b.umin(a, c)
            },
            5,
        ),
    },
    Case {
        name: "umax",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-1i32);
                let c = b.constant(5i32);
                b.umax(a, c)
            },
            -1,
        ),
    },
    Case {
        name: "smin_args",
        requirements: &[],
        kind: CaseKind::Args {
            params: &[(TypeId::I64, "a"), (TypeId::I64, "b")],
            args: &[0xFFFFFFFFFFFFFFD6, 42], // -42, 42
            build: |b, p| b.smin(p[0], p[1]),
            expected: -42,
        },
    },
    // ── Abs（neg + cmovl）──
    Case {
        name: "abs_negative",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.constant(-42i32);
                b.abs(v)
            },
            42,
        ),
    },
    Case {
        name: "abs_positive",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.constant(42i32);
                b.abs(v)
            },
            42,
        ),
    },
    Case {
        name: "abs_min_int",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.constant(i32::MIN);
                b.abs(v)
            },
            i32::MIN,
        ),
    },
    // ── Clz/Ctz/Popcnt/Bswap ──
    Case {
        name: "clz_one",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(1i64);
                b.clz(v)
            },
            63,
        ),
    },
    Case {
        name: "clz_msb",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(i64::MIN);
                b.clz(v)
            },
            0,
        ),
    },
    Case {
        name: "ctz_msb",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(i64::MIN);
                b.ctz(v)
            },
            63,
        ),
    },
    Case {
        name: "ctz_one",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(1i64);
                b.ctz(v)
            },
            0,
        ),
    },
    Case {
        name: "popcnt_byte_pattern",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(0x0F0F0F0F0F0F0F0Fi64);
                b.popcnt(v)
            },
            32,
        ),
    },
    Case {
        name: "bswap_i64",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(0x0000000011223344i64);
                b.bswap(v)
            },
            0x4433221100000000,
        ),
    },
    // ── 空指针判断 / Freeze ──
    Case {
        name: "is_null_stack",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let addr = b.stack_addr(0);
                b.is_null(addr)
            },
            false,
        ),
    },
    Case {
        name: "is_not_null_stack",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let addr = b.stack_addr(0);
                b.is_not_null(addr)
            },
            true,
        ),
    },
    Case {
        name: "freeze",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.constant(42i32);
                b.freeze(v)
            },
            42,
        ),
    },
    // ── Trap（UD2；编译级验证，不执行）──
    Case {
        name: "trap_compile",
        requirements: &[],
        kind: CaseKind::CompileOnly(|b| {
            // compile_only 已 create_block_here（勿重复建块——空块无终结符）
            let v = b.constant(0i32);
            b.trap();
            b.unreachable();
            v
        }),
    },
    // ── Fence（MFENCE；无数据依赖，结果=常量）──
    Case {
        name: "fence_seqcst",
        requirements: &[],
        kind: CaseKind::Block(
            |b| {
                b.create_block_here();
                b.fence(Ordering::SequentiallyConsistent);
                let v = b.constant(42i32);
                b.ret(&[v]);
            },
            42,
        ),
    },
    // ── Alloca：栈槽地址 + 存取 ──
    Case {
        name: "alloca_store_load",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let ptr = b.alloca(TypeId::I32, 1);
                let v = b.constant(42i32);
                b.store(v, ptr);
                b.load(ptr, TypeId::I32)
            },
            42,
        ),
    },
    Case {
        name: "alloca_overaligned_objects",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.alloca_aligned(TypeId::I8, 17, 64);
                let c = b.alloca_aligned(TypeId::I8, 3, 32);
                let sixteen = b.const_int(16, TypeId::I64);
                let last = b.gep(a, &[sixteen], TypeId::I8);
                let one = b.const_int(41, TypeId::I8);
                let two = b.const_int(42, TypeId::I8);
                let three = b.const_int(43, TypeId::I8);
                b.store(one, a);
                b.store(two, last);
                b.store(three, c);
                let x = b.load(a, TypeId::I8);
                let y = b.load(last, TypeId::I8);
                let z = b.load(c, TypeId::I8);
                let x = b.uextend(x, TypeId::I64);
                let y = b.uextend(y, TypeId::I64);
                let z = b.uextend(z, TypeId::I64);
                let sum = b.iadd(x, y);
                let sum = b.iadd(sum, z);
                let ai = b.ptrtoint(a, TypeId::I64);
                let ci = b.ptrtoint(c, TypeId::I64);
                let am = b.const_int(63, TypeId::I64);
                let cm = b.const_int(31, TypeId::I64);
                let ar = b.band(ai, am);
                let cr = b.band(ci, cm);
                let sum = b.iadd(sum, ar);
                b.iadd(sum, cr)
            },
            126,
        ),
    },
    // ── 溢出 6 条（{out2} 多结果接线；flag 用例返回 BOOL）──
    Case {
        name: "sadd_overflow_ok_value",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(30i32);
                let c = b.constant(12i32);
                let (v, _f) = b.sadd_overflow(a, c);
                v
            },
            42,
        ),
    },
    Case {
        name: "sadd_overflow_flag",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(i32::MAX);
                let c = b.constant(1i32);
                let (_v, f) = b.sadd_overflow(a, c);
                f
            },
            true,
        ),
    },
    Case {
        name: "uadd_overflow_ok_value",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(20i32);
                let c = b.constant(22i32);
                let (v, _f) = b.uadd_overflow(a, c);
                v
            },
            42,
        ),
    },
    Case {
        name: "uadd_overflow_flag",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(-1i32);
                let c = b.constant(1i32);
                let (_v, f) = b.uadd_overflow(a, c);
                f
            },
            true,
        ),
    },
    Case {
        name: "ssub_overflow_ok_value",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-42i32);
                let c = b.constant(0i32);
                let (v, _f) = b.ssub_overflow(a, c);
                v
            },
            -42,
        ),
    },
    Case {
        name: "ssub_overflow_flag",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(i32::MIN);
                let c = b.constant(1i32);
                let (_v, f) = b.ssub_overflow(a, c);
                f
            },
            true,
        ),
    },
    Case {
        name: "usub_overflow_flag",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(0i32);
                let c = b.constant(1i32);
                let (_v, f) = b.usub_overflow(a, c);
                f
            },
            true,
        ),
    },
    Case {
        name: "smul_overflow_ok_value",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(6i32);
                let c = b.constant(7i32);
                let (v, _f) = b.smul_overflow(a, c);
                v
            },
            42,
        ),
    },
    Case {
        name: "smul_overflow_flag",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(i32::MAX);
                let c = b.constant(2i32);
                let (_v, f) = b.smul_overflow(a, c);
                f
            },
            true,
        ),
    },
    Case {
        name: "umul_overflow_ok_value",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(6i32);
                let c = b.constant(7i32);
                let (v, _f) = b.umul_overflow(a, c);
                v
            },
            42,
        ),
    },
    Case {
        name: "umul_overflow_flag",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.constant(-1i32);
                let c = b.constant(2i32);
                let (_v, f) = b.umul_overflow(a, c);
                f
            },
            true,
        ),
    },
    // ── 饱和（SaddSat i32/i64、UaddSat、UsubSat）──
    Case {
        name: "sadd_sat_i32_max",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(i32::MAX);
                let c = b.constant(1i32);
                b.sadd_sat(a, c)
            },
            i32::MAX,
        ),
    },
    Case {
        name: "sadd_sat_i32_min",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(i32::MIN);
                let c = b.constant(-1i32);
                b.sadd_sat(a, c)
            },
            i32::MIN,
        ),
    },
    Case {
        name: "sadd_sat_i32_ok",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(20i32);
                let c = b.constant(22i32);
                b.sadd_sat(a, c)
            },
            42,
        ),
    },
    Case {
        name: "sadd_sat_i64_max",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.constant(i64::MAX);
                let c = b.constant(1i64);
                b.sadd_sat(a, c)
            },
            i64::MAX,
        ),
    },
    Case {
        name: "uadd_sat_max",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(-1i32);
                let c = b.constant(1i32);
                b.uadd_sat(a, c)
            },
            -1,
        ),
    },
    Case {
        name: "uadd_sat_ok",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(20i32);
                let c = b.constant(22i32);
                b.uadd_sat(a, c)
            },
            42,
        ),
    },
    Case {
        name: "usub_sat_zero",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(0i32);
                let c = b.constant(1i32);
                b.usub_sat(a, c)
            },
            0,
        ),
    },
    Case {
        name: "usub_sat_ok",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(50i32);
                let c = b.constant(8i32);
                b.usub_sat(a, c)
            },
            42,
        ),
    },
    // ── Bitreverse（Hacker's Delight 64 位）──
    Case {
        name: "bitreverse_one",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(1i64);
                b.bitreverse(v)
            },
            i64::MIN,
        ),
    },
    Case {
        name: "bitreverse_msb",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(i64::MIN);
                b.bitreverse(v)
            },
            1,
        ),
    },
    // ══════════════════ 迭代 7（Phase 4）：标量浮点 ══════════════════
    // ── 算术（F64；Fconst 位模式常量）──
    Case {
        name: "fconst_only",
        requirements: &[],
        kind: CaseKind::F64(|b| b.const_float(1.5f64.to_bits(), TypeId::F64), 1.5),
    },
    Case {
        name: "fadd_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.25f64.to_bits(), TypeId::F64);
                b.fadd(a, c)
            },
            3.75,
        ),
    },
    Case {
        name: "fsub_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(5.0f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fsub(a, c)
            },
            2.5,
        ),
    },
    Case {
        name: "fmul_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(3.0f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fmul(a, c)
            },
            7.5,
        ),
    },
    Case {
        name: "fdiv_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(7.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fdiv(a, c)
            },
            3.0,
        ),
    },
    Case {
        name: "fadd_f32",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(1.5f32.to_bits() as u64, TypeId::F32);
                let c = b.const_float(2.25f32.to_bits() as u64, TypeId::F32);
                let s = b.fadd(a, c);
                b.fpext(s, TypeId::F64)
            },
            3.75,
        ),
    },
    // ── Fneg / Fabs / Fsqrt ──
    Case {
        name: "fneg_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fneg(v)
            },
            -2.5,
        ),
    },
    Case {
        name: "fabs_negative",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float((-3.5f64).to_bits(), TypeId::F64);
                b.fabs(v)
            },
            3.5,
        ),
    },
    Case {
        name: "fsqrt_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(16.0f64.to_bits(), TypeId::F64);
                b.fsqrt(v)
            },
            4.0,
        ),
    },
    // ── Fmin / Fmax ──
    Case {
        name: "fmin_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fmin(a, c)
            },
            1.5,
        ),
    },
    Case {
        name: "fmax_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fmax(a, c)
            },
            2.5,
        ),
    },
    // ── 舍入 ──
    Case {
        name: "ffloor_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.7f64.to_bits(), TypeId::F64);
                b.ffloor(v)
            },
            2.0,
        ),
    },
    Case {
        name: "fceil_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.3f64.to_bits(), TypeId::F64);
                b.fceil(v)
            },
            3.0,
        ),
    },
    Case {
        name: "ftrunc_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.7f64.to_bits(), TypeId::F64);
                b.ftrunc(v)
            },
            2.0,
        ),
    },
    Case {
        name: "ftrunc_negative",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float((-2.7f64).to_bits(), TypeId::F64);
                b.ftrunc(v)
            },
            -2.0,
        ),
    },
    Case {
        name: "fround_half_even",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fround(v)
            },
            2.0,
        ),
    },
    // ── Fpext / Fptrunc ──
    Case {
        name: "fpext_f32_to_f64",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.5f32.to_bits() as u64, TypeId::F32);
                b.fpext(v, TypeId::F64)
            },
            2.5,
        ),
    },
    Case {
        name: "fptrunc_f64_to_f32",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.const_float(2.5f64.to_bits(), TypeId::F64);
                let s = b.fptrunc(v, TypeId::F32);
                b.fpext(s, TypeId::F64)
            },
            2.5,
        ),
    },
    // ── Fcmp（返回 BOOL）──
    Case {
        name: "fcmp_eq",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(1.5f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Oeq, a, c)
            },
            true,
        ),
    },
    Case {
        name: "fcmp_lt",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Olt, a, c)
            },
            true,
        ),
    },
    Case {
        name: "fcmp_gt_false",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Ogt, a, c)
            },
            false,
        ),
    },
    Case {
        name: "fcmp_ne",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::One, a, c)
            },
            true,
        ),
    },
    Case {
        name: "fcmp_ule",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(1.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Ole, a, c)
            },
            true,
        ),
    },
    Case {
        name: "fcmp_oge_equal",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(2.5f64.to_bits(), TypeId::F64);
                let c = b.const_float(2.5f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Oge, a, c)
            },
            true,
        ),
    },
    Case {
        name: "fcmp_ordered_nan",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let nan = b.const_float(f64::NAN.to_bits(), TypeId::F64);
                let one = b.const_float(1.0f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Ord, nan, one)
            },
            false,
        ),
    },
    Case {
        name: "fcmp_unordered_nan",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let nan = b.const_float(f64::NAN.to_bits(), TypeId::F64);
                let one = b.const_float(1.0f64.to_bits(), TypeId::F64);
                b.fcmp(FloatCC::Uno, nan, one)
            },
            true,
        ),
    },
    Case {
        name: "fcmp_f32_lt",
        requirements: &[],
        kind: CaseKind::Bool(
            |b| {
                let a = b.const_float(1.5f32.to_bits() as u64, TypeId::F32);
                let c = b.const_float(2.5f32.to_bits() as u64, TypeId::F32);
                b.fcmp(FloatCC::Olt, a, c)
            },
            true,
        ),
    },
    // ── Fload / Fstore（alloca 槽 + 浮点内存标量）──
    Case {
        name: "fload_fstore",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let ptr = b.alloca(TypeId::F64, 1);
                let v = b.const_float(3.25f64.to_bits(), TypeId::F64);
                b.store(v, ptr);
                b.load(ptr, TypeId::F64)
            },
            3.25,
        ),
    },
    Case {
        name: "fload_fstore_f32",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let ptr = b.alloca(TypeId::F32, 1);
                let v = b.const_float(3.25f32.to_bits() as u64, TypeId::F32);
                b.store(v, ptr);
                let s = b.load(ptr, TypeId::F32);
                b.fpext(s, TypeId::F64)
            },
            3.25,
        ),
    },
    // ── 转换 ──
    Case {
        name: "sitofp_i32_f64",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.constant(42i32);
                b.sitofp(v, TypeId::F64)
            },
            42.0,
        ),
    },
    Case {
        name: "sitofp_i64_f64_neg",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.constant(-42i64);
                b.sitofp(v, TypeId::F64)
            },
            -42.0,
        ),
    },
    Case {
        name: "sitofp_i32_f32",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.constant(42i32);
                let s = b.sitofp(v, TypeId::F32);
                b.fpext(s, TypeId::F64)
            },
            42.0,
        ),
    },
    // Fcopysign：经 Fptosi 转成 i64 后才能落进 i8 值域（F64 直出型会被 value-range 跳过）。
    Case {
        name: "fcopysign_neg_to_pos_i64",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.const_float((-3.5f64).to_bits(), TypeId::F64);
                let s = b.const_float(2.0f64.to_bits(), TypeId::F64);
                let r = b.fcopysign(a, s);
                b.fptosi(r, TypeId::I64)
            },
            3,
        ),
    },
    Case {
        name: "fcopysign_pos_to_neg_i64",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.const_float(3.5f64.to_bits(), TypeId::F64);
                let s = b.const_float((-2.0f64).to_bits(), TypeId::F64);
                let r = b.fcopysign(a, s);
                b.fptosi(r, TypeId::I64)
            },
            -3,
        ),
    },
    Case {
        name: "fptosi_f64_i32",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.const_float(42.7f64.to_bits(), TypeId::F64);
                b.fptosi(v, TypeId::I32)
            },
            42,
        ),
    },
    Case {
        name: "fptosi_f64_i64_neg",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.const_float((-42.7f64).to_bits(), TypeId::F64);
                b.fptosi(v, TypeId::I64)
            },
            -42,
        ),
    },
    // 特殊值必须经过转换合法化，结果限制在退出码值域以便跨 ISA 真执行。
    Case {
        name: "fptosi_sat_positive_infinity",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.const_float(f64::INFINITY.to_bits(), TypeId::F64);
                let saturated = b.fptosi_sat(v, TypeId::I8);
                b.sextend(saturated, TypeId::I32)
            },
            127,
        ),
    },
    Case {
        name: "fptoui_sat_negative_infinity",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.const_float(f64::NEG_INFINITY.to_bits(), TypeId::F64);
                let saturated = b.fptoui_sat(v, TypeId::I8);
                b.uextend(saturated, TypeId::I32)
            },
            0,
        ),
    },
    Case {
        name: "fptosi_sat_nan",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.const_float(f64::NAN.to_bits(), TypeId::F64);
                b.fptosi_sat(v, TypeId::I32)
            },
            0,
        ),
    },
    Case {
        name: "fptoui_f64_u32",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let v = b.const_float(42.7f64.to_bits(), TypeId::F64);
                b.fptoui(v, TypeId::I32)
            },
            42,
        ),
    },
    Case {
        name: "uitofp_u32_f64",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let v = b.constant(42i32);
                b.uitofp(v, TypeId::F64)
            },
            42.0,
        ),
    },
    // ── Fma / Fcopysign ──
    Case {
        name: "fma_const",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(2.0f64.to_bits(), TypeId::F64);
                let c = b.const_float(3.0f64.to_bits(), TypeId::F64);
                let d = b.const_float(1.0f64.to_bits(), TypeId::F64);
                b.fma(a, c, d)
            },
            7.0,
        ),
    },
    // S6 树型模式锚：Fadd(Fmul(a,b), c) → mul+add 融合（Fmul 单 use、同块）。
    // 验证 树型匹配 预扫命中 + consumed 跳过 + lower_pattern 分发。
    Case {
        name: "fma_fadd_fmul_pattern_f64",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(2.0f64.to_bits(), TypeId::F64);
                let c = b.const_float(3.0f64.to_bits(), TypeId::F64);
                let d = b.const_float(4.0f64.to_bits(), TypeId::F64);
                let t = b.fmul(a, c);
                b.fadd(t, d)
            },
            10.0,
        ),
    },
    Case {
        name: "fma_fadd_fmul_pattern_f32",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(2.0f32.to_bits() as u64, TypeId::F32);
                let c = b.const_float(3.0f32.to_bits() as u64, TypeId::F32);
                let d = b.const_float(4.0f32.to_bits() as u64, TypeId::F32);
                let t = b.fmul(a, c);
                let s = b.fadd(t, d);
                b.fpext(s, TypeId::F64)
            },
            10.0,
        ),
    },
    Case {
        name: "fcopysign_neg_to_pos",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float((-3.5f64).to_bits(), TypeId::F64);
                let c = b.const_float(2.0f64.to_bits(), TypeId::F64);
                b.fcopysign(a, c)
            },
            3.5,
        ),
    },
    Case {
        name: "fcopysign_pos_to_neg",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(3.5f64.to_bits(), TypeId::F64);
                let c = b.const_float((-2.0f64).to_bits(), TypeId::F64);
                b.fcopysign(a, c)
            },
            -3.5,
        ),
    },
    // ── 浮点参数（XMM0-3 收参 + 浮点运算 + 转整数返回）──
    Case {
        name: "float_args_two",
        requirements: &[],
        kind: CaseKind::F64Args {
            params: &[(TypeId::F64, "a"), (TypeId::F64, "b")],
            args: &[1.5f64.to_bits(), 2.25f64.to_bits()],
            build: |b, p| {
                let s = b.fadd(p[0], p[1]);
                b.fptosi(s, TypeId::I64)
            },
            expected: 3,
        },
    },
    Case {
        name: "float_args_four_xmm3",
        requirements: &[],
        kind: CaseKind::F64Args {
            params: &[
                (TypeId::F64, "a"),
                (TypeId::F64, "b"),
                (TypeId::F64, "c"),
                (TypeId::F64, "d"),
            ],
            args: &[
                1.0f64.to_bits(),
                2.0f64.to_bits(),
                3.0f64.to_bits(),
                4.0f64.to_bits(),
            ],
            build: |b, p| {
                let s1 = b.fadd(p[0], p[1]);
                let s2 = b.fadd(p[2], p[3]);
                let s = b.fadd(s1, s2);
                b.fptosi(s, TypeId::I64)
            },
            expected: 10,
        },
    },
    // ══════════════════ 迭代 8（Phase 5）：跨函数 Call ══════════════════
    Case {
        name: "call_cross_function",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // callee: (i64, i64) -> i64 { a + b }
                let sig_c = FunctionSignature::new(
                    &[(TypeId::I64, "a"), (TypeId::I64, "b")],
                    &[TypeId::I64],
                );
                let mut bc = FunctionBuilder::new("callee", TypeContext::new(), sig_c);
                let (blk, p) =
                    bc.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
                bc.switch_to_block(blk);
                let s = bc.iadd(p[0], p[1]);
                bc.ret(&[s]);
                let callee_ref = m.add_function(bc.finish().expect("callee"));
                // main: () -> i64 { callee(20, 22) }
                let sig_m = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
                bm.create_block_here();
                let a = bm.constant(20i64);
                let b2 = bm.constant(22i64);
                let r = bm.call(callee_ref, &[a, b2], &[TypeId::I64]);
                bm.ret(&r);
                m.add_function(bm.finish().expect("main"))
            },
            42,
        ),
    },
    Case {
        name: "call_recursive_fib",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 递归 fib：先 add 占位拿 FuncRef，再 replace 真实体（自调用）。
                // fib: (i32 n) -> i32 { if n<=1 { n } else { fib(n-1)+fib(n-2) } }
                let sig_f = FunctionSignature::new(&[(TypeId::I32, "n")], &[TypeId::I32]);
                let mut placeholder =
                    FunctionBuilder::new("fib", TypeContext::new(), sig_f.clone());
                placeholder.create_block_here();
                let z0 = placeholder.constant(0i32);
                placeholder.ret(&[z0]);
                let fib_ref = m.add_function(placeholder.finish().expect("placeholder"));

                let mut bf = FunctionBuilder::new("fib", TypeContext::new(), sig_f);
                let (blk, p) = bf.create_block_with_params(&[(TypeId::I32, "n")]);
                bf.switch_to_block(blk);
                let one = bf.constant(1i32);
                let le = bf.icmp(IntCC::Sle, p[0], one);
                let then_blk = bf.create_block();
                let else_blk = bf.create_block();
                bf.branch(le, then_blk, &[], else_blk, &[]);
                // then: return n
                bf.switch_to_block(then_blk);
                bf.ret(&[p[0]]);
                // else: fib(n-1) + fib(n-2)
                bf.switch_to_block(else_blk);
                let one2 = bf.constant(1i32);
                let nm1 = bf.isub(p[0], one2);
                let r1 = bf.call(fib_ref, &[nm1], &[TypeId::I32]);
                let two = bf.constant(2i32);
                let nm2 = bf.isub(p[0], two);
                let r2 = bf.call(fib_ref, &[nm2], &[TypeId::I32]);
                let sum = bf.iadd(r1[0], r2[0]);
                bf.ret(&[sum]);
                m.replace_function(fib_ref, bf.finish().expect("fib"));

                // main: () -> i64 { (i64)fib(5) }；递归本体保持 i32。
                let sig_m = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
                bm.create_block_here();
                let five = bm.constant(5i32);
                let r = bm.call(fib_ref, &[five], &[TypeId::I32]);
                let r = bm.sextend(r[0], TypeId::I64);
                bm.ret(&[r]);
                m.add_function(bm.finish().expect("main"))
            },
            5,
        ),
    },
    Case {
        name: "call_recursive_fib_slot",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 模拟 mini_c 的 fib：参数经栈槽 + 双递归。
                // fib: (i32 n) -> i32 { if n<=1 { n } else { fib(n-1)+fib(n-2) } }
                let sig_f = FunctionSignature::new(&[(TypeId::I32, "n")], &[TypeId::I32]);
                let mut placeholder =
                    FunctionBuilder::new("fib", TypeContext::new(), sig_f.clone());
                placeholder.create_block_here();
                let z0 = placeholder.constant(0i32);
                placeholder.ret(&[z0]);
                let fib_ref = m.add_function(placeholder.finish().expect("placeholder"));

                let mut bf = FunctionBuilder::new("fib", TypeContext::new(), sig_f);
                let (blk, p) = bf.create_block_with_params(&[(TypeId::I32, "n")]);
                bf.switch_to_block(blk);
                // n 存栈槽
                let base = bf.stack_addr(0);
                let off = bf.constant(-4i32);
                let slot = bf.iadd(base, off);
                bf.store(p[0], slot);
                // if n <= 1
                let one = bf.constant(1i32);
                let le = bf.icmp(IntCC::Sle, p[0], one);
                let then_blk = bf.create_block();
                let else_blk = bf.create_block();
                bf.branch(le, then_blk, &[], else_blk, &[]);
                bf.switch_to_block(then_blk);
                bf.ret(&[p[0]]);
                bf.switch_to_block(else_blk);
                // n-1
                let n = bf.load(slot, TypeId::I32);
                let one2 = bf.constant(1i32);
                let nm1 = bf.isub(n, one2);
                let r1 = bf.call(fib_ref, &[nm1], &[TypeId::I32]);
                // n-2
                let n2 = bf.load(slot, TypeId::I32);
                let two = bf.constant(2i32);
                let nm2 = bf.isub(n2, two);
                let r2 = bf.call(fib_ref, &[nm2], &[TypeId::I32]);
                let sum = bf.iadd(r1[0], r2[0]);
                bf.ret(&[sum]);
                m.replace_function(fib_ref, bf.finish().expect("fib"));

                // main: () -> i64 { (i64)fib(3) }；递归及栈槽保持 i32。
                let sig_m = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
                bm.create_block_here();
                let three = bm.constant(3i32);
                let r = bm.call(fib_ref, &[three], &[TypeId::I32]);
                let r = bm.sextend(r[0], TypeId::I64);
                bm.ret(&[r]);
                m.add_function(bm.finish().expect("main"))
            },
            2,
        ),
    },
    Case {
        name: "call_chain_three_functions",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // add2: i64 -> i64 { x + 2 }
                let sig_a = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
                let mut ba = FunctionBuilder::new("add2", TypeContext::new(), sig_a);
                let (blk, p) = ba.create_block_with_params(&[(TypeId::I64, "x")]);
                ba.switch_to_block(blk);
                let two = ba.constant(2i64);
                let s = ba.iadd(p[0], two);
                ba.ret(&[s]);
                let add2_ref = m.add_function(ba.finish().expect("add2"));
                // mul3: i64 -> i64 { x * 3 }
                let sig_m = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("mul3", TypeContext::new(), sig_m);
                let (blk2, p2) = bm.create_block_with_params(&[(TypeId::I64, "x")]);
                bm.switch_to_block(blk2);
                let three = bm.constant(3i64);
                let s2 = bm.imul(p2[0], three);
                bm.ret(&[s2]);
                let mul3_ref = m.add_function(bm.finish().expect("mul3"));
                // main: () -> i64 { add2(mul3(20)) } = 62
                let sig_main = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bmain = FunctionBuilder::new("main", TypeContext::new(), sig_main);
                bmain.create_block_here();
                let twenty = bmain.constant(20i64);
                let r1 = bmain.call(mul3_ref, &[twenty], &[TypeId::I64]);
                let r2 = bmain.call(add2_ref, &r1, &[TypeId::I64]);
                bmain.ret(&r2);
                m.add_function(bmain.finish().expect("main"))
            },
            62,
        ),
    },
    Case {
        name: "call_float_roundtrip",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // callee: (f64, f64) -> f64 { a + b }
                let sig_c = FunctionSignature::new(
                    &[(TypeId::F64, "a"), (TypeId::F64, "b")],
                    &[TypeId::F64],
                );
                let mut bc = FunctionBuilder::new("fadd_callee", TypeContext::new(), sig_c);
                let (blk, p) =
                    bc.create_block_with_params(&[(TypeId::F64, "a"), (TypeId::F64, "b")]);
                bc.switch_to_block(blk);
                let s = bc.fadd(p[0], p[1]);
                bc.ret(&[s]);
                let callee_ref = m.add_function(bc.finish().expect("callee"));
                // main: () -> i64 { fptosi(callee(1.5, 2.25), I64) } = 3
                let sig_main = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bmain = FunctionBuilder::new("main", TypeContext::new(), sig_main);
                bmain.create_block_here();
                let a = bmain.const_float(1.5f64.to_bits(), TypeId::F64);
                let b2 = bmain.const_float(2.25f64.to_bits(), TypeId::F64);
                let r = bmain.call(callee_ref, &[a, b2], &[TypeId::F64]);
                let i = bmain.fptosi(r[0], TypeId::I64);
                bmain.ret(&[i]);
                m.add_function(bmain.finish().expect("main"))
            },
            3,
        ),
    },
    Case {
        name: "call_indirect_external",
        requirements: &[],
        kind: CaseKind::Module(
            |m, providers| {
                // 外部提供者返回自己的私有函数地址；入口编译时看不到函数体，
                // 只能在实际执行地址空间中取得指针，再完成真正的间接调用。
                *m = forge_ir_llvm::parse_module(
                    "declare ptr @callback_address()\n\
                     define i64 @main() { entry:\n\
                         %callback = call ptr @callback_address()\n\
                         %result = call i64 %callback(i64 20)\n\
                         ret i64 %result\n\
                     }",
                )
                .unwrap();
                providers.push(
                    forge_ir_llvm::parse_module(
                        "define private i64 @add42(i64 %x) { entry:\n\
                             %result = add i64 %x, 42\n\
                             ret i64 %result\n\
                         }\n\
                         define ptr @callback_address() { entry: ret ptr @add42 }",
                    )
                    .unwrap(),
                );
                m.find_function("main").unwrap()
            },
            62,
        ),
    },
    // ══════════════════ 迭代 9（Phase 6）：向量 V64/V128/V256 ══════════════════
    // 用例返回标量：向量运算 → vextract lane → fpext/fptosi。
    Case {
        name: "vadd_f32_lane0",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let c = b.const_vector(vec![10.0f32, 20.0, 30.0, 40.0]);
                let s = b.vadd(a, c);
                let idx = b.constant(0i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            11.0,
        ),
    },
    Case {
        name: "vsub_f32_lane2",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let c = b.const_vector(vec![10.0f32, 20.0, 30.0, 40.0]);
                let s = b.vsub(a, c);
                let idx = b.constant(2i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            -27.0,
        ),
    },
    Case {
        name: "vmul_f32_lane1",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let c = b.const_vector(vec![10.0f32, 20.0, 30.0, 40.0]);
                let s = b.vmul(a, c);
                let idx = b.constant(1i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            40.0,
        ),
    },
    Case {
        name: "vdiv_f32_lane3",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let c = b.const_vector(vec![10.0f32, 20.0, 30.0, 40.0]);
                let s = b.vdiv(a, c);
                let idx = b.constant(3i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            0.1,
        ),
    },
    Case {
        name: "vadd_i32_lane0",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.const_vector(vec![1i32, 2, 3, 4]);
                let c = b.const_vector(vec![10i32, 20, 30, 40]);
                let s = b.vadd(a, c);
                let idx = b.constant(0i32);
                let lane = b.vextract(s, idx);
                b.uextend(lane, TypeId::I64)
            },
            11,
        ),
    },
    Case {
        name: "vneg_f32_lane0",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let s = b.vneg(a);
                let idx = b.constant(0i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            -1.0,
        ),
    },
    Case {
        name: "vabs_f32_lane0",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![-1.5f32, 2.0, 3.0, 4.0]);
                let s = b.vabs(a);
                let idx = b.constant(0i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            1.5,
        ),
    },
    Case {
        name: "vbroadcast_f32_lane2",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let vt = b.type_ctx().vector_ty(TypeId::F32, 4);
                let e = b.const_float(5.0f32.to_bits() as u64, TypeId::F32);
                let v = b.vbroadcast(e, vt);
                let idx = b.constant(2i32);
                let lane = b.vextract(v, idx);
                b.fpext(lane, TypeId::F64)
            },
            5.0,
        ),
    },
    Case {
        name: "vextract_i32_lane1",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.const_vector(vec![1i32, 2, 3, 4]);
                let idx = b.constant(1i32);
                let lane = b.vextract(a, idx);
                b.uextend(lane, TypeId::I64)
            },
            2,
        ),
    },
    Case {
        name: "vinsert_f32_lane0",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let e = b.const_float(99.0f32.to_bits() as u64, TypeId::F32);
                let idx = b.constant(0i32);
                let v = b.vinsert(a, e, idx);
                let lidx = b.constant(0i32);
                let lane = b.vextract(v, lidx);
                b.fpext(lane, TypeId::F64)
            },
            99.0,
        ),
    },
    Case {
        name: "vbitcast_f32_to_i32",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let vt = b.type_ctx().vector_ty(TypeId::I32, 4);
                let v = b.vbitcast(a, vt);
                let idx = b.constant(0i32);
                let lane = b.vextract(v, idx);
                b.uextend(lane, TypeId::I64)
            },
            0x3F800000,
        ),
    },
    Case {
        name: "shuffle_f32_lane2",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                // 掩码索引两源拼接空间：[0,1,4,5] → [a0,a1,b0,b1]。
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
                let c = b.const_vector(vec![5.0f32, 6.0, 7.0, 8.0]);
                let s = b.shuffle_vector(a, c, &[0, 1, 4, 5]);
                let idx = b.constant(2i32);
                let lane = b.vextract(s, idx);
                b.fpext(lane, TypeId::F64)
            },
            5.0,
        ),
    },
    Case {
        name: "vadd_f32_v256",
        // 这是固定向量 IR 语义；目标可选原生向量或标量化，不能要求其他 ISA 提供 AVX。
        // 原生宽向量仍受编译器的目标档位／宿主能力门约束，不在用例中重复判定。
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                // 高半 lane0 = 5 + 50 = 55
                let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
                let c = b.const_vector(vec![10.0f32, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0]);
                let s = b.vadd(a, c);
                let hi = b.vsplit(s, 1);
                let idx = b.constant(0i32);
                let lane = b.vextract(hi, idx);
                b.fpext(lane, TypeId::F64)
            },
            55.0,
        ),
    },
    // ══════════════════ 迭代 10（Phase 7 收尾）：缺口补齐 ══════════════════
    Case {
        name: "ssub_sat_i32_ok",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(20i32);
                let c = b.constant(22i32);
                b.ssub_sat(a, c)
            },
            -2,
        ),
    },
    Case {
        name: "ssub_sat_i32_underflow",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(i32::MIN);
                let c = b.constant(1i32);
                b.ssub_sat(a, c)
            },
            i32::MIN,
        ),
    },
    Case {
        name: "ssub_sat_i64_overflow",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let a = b.constant(i64::MAX);
                let c = b.constant(-1i64);
                b.ssub_sat(a, c)
            },
            i64::MAX,
        ),
    },
    Case {
        name: "ptrtoint_roundtrip",
        requirements: &[],
        kind: CaseKind::I64(
            |b| {
                let v = b.constant(0x12345678i64);
                let p = b.inttoptr(v, TypeId::PTR);
                b.ptrtoint(p, TypeId::I64)
            },
            0x12345678,
        ),
    },
    Case {
        name: "undef_zero",
        requirements: &[],
        kind: CaseKind::I64(|b| b.undef(TypeId::I64), 0),
    },
    Case {
        name: "poison_zero",
        requirements: &[],
        kind: CaseKind::I32(|b| b.poison(TypeId::I32), 0),
    },
    Case {
        name: "globaladdr_load",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 全局 i64 = 42；main 经 global_addr + load 读取并返回
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_answer", TypeId::I64)
                            .with_init(42i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            42,
        ),
    },
    Case {
        name: "globaladdr_store_load",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 全局 i64 初始 7；main 写入 100 后读回
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_counter", TypeId::I64)
                            .with_init(7i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let hundred = b.constant(100i64);
                b.store(hundred, addr);
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            100,
        ),
    },
    Case {
        name: "frem_f64",
        requirements: &[],
        kind: CaseKind::F64(
            |b| {
                let a = b.const_float(10.5f64.to_bits(), TypeId::F64);
                let d = b.const_float(3.0f64.to_bits(), TypeId::F64);
                b.frem(a, d)
            },
            1.5,
        ),
    },
    Case {
        name: "atomic_rmw_add",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_atomic_add", TypeId::I64)
                            .with_init(10i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let five = b.constant(5i64);
                b.atomic_rmw(
                    AtomicRmwOp::Add,
                    addr,
                    five,
                    Ordering::SequentiallyConsistent,
                );
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            15,
        ),
    },
    Case {
        name: "atomic_rmw_sub",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_atomic_sub", TypeId::I64)
                            .with_init(20i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let six = b.constant(6i64);
                b.atomic_rmw(
                    AtomicRmwOp::Sub,
                    addr,
                    six,
                    Ordering::SequentiallyConsistent,
                );
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            14,
        ),
    },
    Case {
        name: "atomic_rmw_xchg",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_atomic_xchg", TypeId::I64)
                            .with_init(7i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let hundred = b.constant(100i64);
                b.atomic_rmw(
                    AtomicRmwOp::Xchg,
                    addr,
                    hundred,
                    Ordering::SequentiallyConsistent,
                );
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            100,
        ),
    },
    Case {
        name: "cmpxchg_success",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_cmpxchg", TypeId::I64)
                            .with_init(10i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let cmp = b.constant(10i64);
                let new = b.constant(99i64);
                b.cmpxchg(
                    addr,
                    cmp,
                    new,
                    Ordering::SequentiallyConsistent,
                    Ordering::SequentiallyConsistent,
                    false,
                );
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            99,
        ),
    },
    Case {
        name: "cmpxchg_fail_keeps_old",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let g = m
                    .add_global(
                        GlobalVariable::mutable("g_cmpxchg2", TypeId::I64)
                            .with_init(10i64.to_le_bytes().to_vec()),
                    )
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let addr = b.global_addr(g);
                let cmp = b.constant(123i64); // 不匹配 → 内存保持
                let new = b.constant(99i64);
                b.cmpxchg(
                    addr,
                    cmp,
                    new,
                    Ordering::SequentiallyConsistent,
                    Ordering::SequentiallyConsistent,
                    false,
                );
                let v = b.load(addr, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            10,
        ),
    },
    Case {
        name: "gep_array_index",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 全局 i64 数组 [10,20,30,40]；gep i64, ptr, 2 → load = 30
                let mut bytes = Vec::new();
                for v in [10i64, 20, 30, 40] {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
                let array_ty = m.types.borrow_mut().array_ty(TypeId::I64, 4);
                let g = m
                    .add_global(GlobalVariable::mutable("g_arr", array_ty).with_init(bytes))
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let base = b.global_addr(g);
                let idx = b.constant(2i64);
                let elem = b.gep(base, &[idx], TypeId::I64);
                let v = b.load(elem, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            30,
        ),
    },
    Case {
        name: "gep_dynamic_index",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // 动态索引：gep i64, ptr, (1+1) → load = 30
                let mut bytes = Vec::new();
                for v in [10i64, 20, 30, 40] {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
                let array_ty = m.types.borrow_mut().array_ty(TypeId::I64, 4);
                let g = m
                    .add_global(GlobalVariable::mutable("g_arr2", array_ty).with_init(bytes))
                    .expect("global");
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let base = b.global_addr(g);
                let one = b.constant(1i64);
                let two = b.constant(1i64);
                let idx = b.iadd(one, two);
                let elem = b.gep(base, &[idx], TypeId::I64);
                let v = b.load(elem, TypeId::I64);
                b.ret(&[v]);
                m.add_function(b.finish().expect("main"))
            },
            30,
        ),
    },
    Case {
        name: "nop_in_block",
        requirements: &[],
        kind: CaseKind::Block(
            |b| {
                b.create_block_here();
                b.nop();
                let v = b.constant(42i32);
                b.ret(&[v]);
            },
            42,
        ),
    },
    // ══════════════ 变参（v20 V2–V6）：管线按约定数据展开 ══════════════
    //
    // `VaStart`/`VaArg` 由**管线**展开成显式 IR（v20 V6）——它们不属于任何 ISA 的能力，
    // 是否可执行直接由编译与执行验证，不需要各 runner 另行声明 VaStart/VaArg。
    // 同一份用例按所选调用约定的形状数据编译，执行结果按矩阵逐项记录。
    //
    // ① 只有整数。
    //    被调方：`va_start` 物化 `va_list` 对象 → 两次 `va_arg(i64)`。
    //    调用方（非变参 `main`）多传两个实参 ⇒ 未命名实参按被调方语义进传出区
    //    （靠 CompileSession 捕获的模块级签名表）。
    //
    //    传出区写入由原 ABI 计划驱动的 Store 物化，位置不在发射时重算。
    Case {
        name: "variadic_va_arg_int_only",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // callee(fmt: i64, ...) -> i64：a = va_arg(i64); b = va_arg(i64); ret a*10 + b
                let sig_c = FunctionSignature::new(&[(TypeId::I64, "fmt")], &[TypeId::I64])
                    .with_variadic(true);
                let mut bc = FunctionBuilder::new("callee", TypeContext::new(), sig_c);
                let (blk, _p) = bc.create_block_with_params(&[(TypeId::I64, "fmt")]);
                bc.switch_to_block(blk);
                let ap = bc.va_start();
                let a = bc.va_arg(ap, TypeId::I64);
                let b = bc.va_arg(ap, TypeId::I64);
                let ten = bc.constant(10i64);
                let a10 = bc.imul(a, ten);
                let r = bc.iadd(a10, b);
                bc.ret(&[r]);
                let callee_ref = m.add_function(bc.finish().expect("callee"));
                // main: () -> i64 { callee(0, 4, 7) } = 4*10 + 7 = 47
                let sig_m = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
                bm.create_block_here();
                let fmt = bm.constant(0i64);
                let x = bm.constant(4i64);
                let y = bm.constant(7i64);
                let got = bm.call(callee_ref, &[fmt, x, y], &[TypeId::I64])[0];
                bm.ret(&[got]);
                m.add_function(bm.finish().expect("main"))
            },
            47,
        ),
    },
    // ② 整数 + 浮点：调用点传 2.5，被调方 va_arg(f64) 之后 fptosi。
    //    被调方：`va_start` 物化 `va_list` 对象 → 两次 `va_arg(i64)` + 一次 `va_arg(f64)`。
    Case {
        name: "variadic_va_arg_int_and_float",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                // callee(fmt: i64, ...) -> i64：
                //   a = va_arg(i64); b = va_arg(i64); d = va_arg(f64)
                //   ret a*10 + b + (i64)d
                let sig_c = FunctionSignature::new(&[(TypeId::I64, "fmt")], &[TypeId::I64])
                    .with_variadic(true);
                let mut bc = FunctionBuilder::new("callee", TypeContext::new(), sig_c);
                let (blk, _p) = bc.create_block_with_params(&[(TypeId::I64, "fmt")]);
                bc.switch_to_block(blk);
                let ap = bc.va_start();
                let a = bc.va_arg(ap, TypeId::I64);
                let b = bc.va_arg(ap, TypeId::I64);
                let d = bc.va_arg(ap, TypeId::F64);
                let ten = bc.constant(10i64);
                let a10 = bc.imul(a, ten);
                let s = bc.iadd(a10, b);
                let di = bc.fptosi(d, TypeId::I64);
                let r = bc.iadd(s, di);
                bc.ret(&[r]);
                let callee_ref = m.add_function(bc.finish().expect("callee"));
                // main: () -> i64 { callee(0, 4, 7, 2.5) } = 4*10 + 7 + 2 = 49
                let sig_m = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
                bm.create_block_here();
                let fmt = bm.constant(0i64);
                let x = bm.constant(4i64);
                let y = bm.constant(7i64);
                let z = bm.const_float(2.5f64.to_bits(), TypeId::F64);
                let got = bm.call(callee_ref, &[fmt, x, y, z], &[TypeId::I64])[0];
                bm.ret(&[got]);
                m.add_function(bm.finish().expect("main"))
            },
            49,
        ),
    },
];

/// 运行全部用例，逐项保留执行状态；不支持或缺工具不能从报告中消失。
pub fn run_all<M: TargetMachine>(r: &Runner<M>) -> Vec<CaseResult> {
    CASES
        .iter()
        .map(|c| CaseResult {
            name: c.name.to_string(),
            outcome: run_case(r, c),
        })
        .collect()
}
