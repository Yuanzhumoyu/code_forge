//! Executor trait — 统一的 JIT 产物执行抽象。
//!
//! - 本机（x86_64）：完整 JIT 链接 + 编译适配器（真实执行）
//! - riscv64（QEMU system-mode + UART）：见 `super::qemu`
//! - aarch64（QEMU system-mode + UART）：见 `super::qemu_aarch64`
//!
//! 返回通道由执行器按调用约定读取：整数返回与 f64 返回分别选择相应寄存器。

use code_forge::backend::{CompiledArtifact, CompiledFunction, CompiledModule};

/// 统一执行抽象：把编译产物执行起来并读返回值。
pub trait Executor {
    /// 仅用于诊断，第三方执行器不需要扩展公共架构枚举。
    fn name(&self) -> &str;

    /// 实际返回通道的有符号整数范围，与客体指针或计算宽度无关。
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64>;

    /// 执行器为当前运行环境确认的 CPU 扩展；仅在编译选项中请求扩展不能证明可执行。
    /// 名称由具体后端解释，通用层不维护扩展目录；未确认时保守拒绝显式扩展用例。
    fn supports_feature(&self, _name: &str) -> bool {
        false
    }

    /// 浮点返回需要独立的寄存器读取路径，不能把整数返回寄存器解释为浮点返回位模式。
    fn supports_f64_result(&self) -> bool {
        false
    }
    fn exec_f64(&self, _compiled: &CompiledArtifact) -> Result<f64, String> {
        Err(format!("{} 未提供浮点返回通道", self.name()))
    }

    /// 执行完整产物：整数/指针位模式实参，整数/指针位模式返回。
    fn exec(&self, _compiled: &CompiledArtifact, _args: &[u64]) -> Result<u64, String> {
        Err(format!("{} 未提供编译产物执行通道", self.name()))
    }

    /// 手写汇编使用明确的裸代码通道；不虚构源码签名。
    fn exec_code(&self, _code: &CompiledFunction, _args: &[u64]) -> Result<u64, String> {
        Err(format!("{} 未提供裸代码通道", self.name()))
    }

    fn exec_code_f64(&self, _code: &CompiledFunction) -> Result<f64, String> {
        Err(format!("{} 未提供裸代码浮点通道", self.name()))
    }

    fn exec_code_f64_args(&self, _code: &CompiledFunction, _args: &[u64]) -> Result<u64, String> {
        Err(format!("{} 未提供裸代码浮点参数通道", self.name()))
    }

    /// 共同链接完整编译模块集合；入口编号只属于显式指定的模块。
    /// 提供者携带自己的符号、布局和实例能力，不能退化成宿主地址或裸代码。
    fn exec_modules(
        &self,
        _modules: &[&CompiledModule],
        _main_module: usize,
        _main: &str,
        _args: &[u64],
    ) -> Result<u64, String> {
        Err(format!("{} 未提供模块集合执行通道", self.name()))
    }

    /// 执行**带浮点参数**的编译产物：`args` 是 f64 的**位模式**，按该架构的
    /// 调用约定进浮点参数寄存器（riscv LP64D = fa0..、x86 SysV = xmm0..）。
    ///
    /// 默认返回 `Err`，矩阵如派发到未实现的执行方法则记录失败；不能从 IR 操作
    /// 名单推断通道能力，也不能把执行器错误文本当作编译器的 Unsupported。
    fn exec_f64_args(&self, _compiled: &CompiledArtifact, _args: &[u64]) -> Result<u64, String> {
        Err(format!(
            "{} 执行器未实现浮点参数执行（`Executor::exec_f64_args`）",
            self.name()
        ))
    }
}

/// 本机 x86 执行器：实例链接与编译生成的参数/返回适配器。
pub struct NativeExecutor;

impl NativeExecutor {
    /// 准备一个独立整数／指针位模式入口；实际调用显式 unsafe，重复调用不重新编译。
    pub fn prepare<M: code_forge::backend::TargetMachine>(
        context: std::sync::Arc<code_forge::backend::CompileContext<M>>,
        compiled: &CompiledArtifact,
    ) -> Result<super::PreparedNativeCall<M>, String> {
        super::PreparedNativeModule::from_artifact(context, compiled)?.prepare(
            0,
            "entry",
            super::NativeArguments::Integer,
            super::NativeResult::Integer,
        )
    }

    /// 一次链接完整模块集合；各入口的适配缓存由返回的准备模块拥有。
    pub fn prepare_modules<M: code_forge::backend::TargetMachine>(
        context: std::sync::Arc<code_forge::backend::CompileContext<M>>,
        modules: &[&CompiledModule],
    ) -> Result<super::PreparedNativeModule<M>, String> {
        super::PreparedNativeModule::new(context, modules)
    }

    /// 完整模块共享一次链接；入口名只在指定模块中选取，声明按实际地址找回定义。
    pub fn execute_modules<M: code_forge::backend::TargetMachine>(
        context: std::sync::Arc<code_forge::backend::CompileContext<M>>,
        modules: &[&CompiledModule],
        main_module: usize,
        main: &str,
        args: &[u64],
    ) -> Result<u64, String> {
        super::native::execute_modules(
            context,
            modules,
            main_module,
            main,
            args,
            super::channel::Arguments::Integer,
            super::channel::ResultChannel::Integer,
        )
    }

    /// 显式机器上下文用于实际产物；调用方不需要按名字重新查后端目录。
    pub fn execute<M: code_forge::backend::TargetMachine>(
        context: std::sync::Arc<code_forge::backend::CompileContext<M>>,
        compiled: &CompiledArtifact,
        args: &[u64],
    ) -> Result<u64, String> {
        super::native::execute(
            context,
            compiled,
            args,
            super::channel::Arguments::Integer,
            super::channel::ResultChannel::Integer,
        )
    }

    pub fn execute_f64<M: code_forge::backend::TargetMachine>(
        context: std::sync::Arc<code_forge::backend::CompileContext<M>>,
        compiled: &CompiledArtifact,
    ) -> Result<f64, String> {
        super::native::execute(
            context,
            compiled,
            &[],
            super::channel::Arguments::Integer,
            super::channel::ResultChannel::F64,
        )
        .map(f64::from_bits)
    }

    pub fn execute_f64_args<M: code_forge::backend::TargetMachine>(
        context: std::sync::Arc<code_forge::backend::CompileContext<M>>,
        compiled: &CompiledArtifact,
        args: &[u64],
    ) -> Result<u64, String> {
        super::native::execute(
            context,
            compiled,
            args,
            super::channel::Arguments::F64,
            super::channel::ResultChannel::Integer,
        )
    }

    pub fn exec_f32(&self, compiled: &CompiledArtifact) -> Result<f32, String> {
        super::native::execute(
            native_context(),
            compiled,
            &[],
            super::channel::Arguments::Integer,
            super::channel::ResultChannel::F32,
        )
        .map(|v| f32::from_bits(v as u32))
    }
}

fn native_context()
-> std::sync::Arc<code_forge::backend::CompileContext<code_forge::backend::x86::TargetMachine>> {
    std::sync::Arc::new(code_forge::backend::CompileContext::new(
        std::sync::Arc::new(code_forge::backend::x86::TargetMachine::new()),
        code_forge::backend::CompileOptions::off(),
    ))
}

impl Executor for NativeExecutor {
    fn name(&self) -> &str {
        "native x86_64"
    }
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
        i64::MIN..=i64::MAX
    }
    fn supports_f64_result(&self) -> bool {
        true
    }
    fn exec(&self, compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
        Self::execute(native_context(), compiled, args)
    }
    fn exec_modules(
        &self,
        modules: &[&CompiledModule],
        main_module: usize,
        main: &str,
        args: &[u64],
    ) -> Result<u64, String> {
        Self::execute_modules(native_context(), modules, main_module, main, args)
    }
    fn exec_f64(&self, compiled: &CompiledArtifact) -> Result<f64, String> {
        Self::execute_f64(native_context(), compiled)
    }
    fn exec_f64_args(&self, compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
        Self::execute_f64_args(native_context(), compiled, args)
    }
    fn exec_code(&self, code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
        super::native::execute_code(code, args)
    }
}

/// QEMU riscv64 执行器（UART 结果 + sifive_test 成功退出；见 `super::qemu`）。
/// 本机无 QEMU 时返回错误，矩阵由工具探测报告 unavailable。
pub struct QemuRiscv64Executor;

impl Executor for QemuRiscv64Executor {
    fn name(&self) -> &str {
        "QEMU riscv64"
    }
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
        // UART 记录保存完整返回寄存器；范围来自协议能力，与宿主退出码无关。
        i64::MIN..=i64::MAX
    }

    fn supports_feature(&self, name: &str) -> bool {
        // 启动器固定选择 rv64 CPU，具备标准 A 扩展；不能凭编译请求承诺其它扩展。
        name == "a"
    }

    fn supports_f64_result(&self) -> bool {
        true
    }
    fn exec_f64(&self, compiled: &CompiledArtifact) -> Result<f64, String> {
        super::qemu::exec_riscv64_f64(compiled)
    }

    fn exec(&self, compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
        super::qemu::exec_riscv64(compiled, args)
    }

    fn exec_code(&self, code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
        super::qemu::exec_riscv64_single_code(code, args)
    }
    fn exec_code_f64(&self, code: &CompiledFunction) -> Result<f64, String> {
        super::qemu::exec_riscv64_code_f64(code)
    }
    fn exec_code_f64_args(&self, code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
        super::qemu::exec_riscv64_code_f64_args(code, args)
    }

    fn exec_modules(
        &self,
        modules: &[&CompiledModule],
        main_module: usize,
        main: &str,
        args: &[u64],
    ) -> Result<u64, String> {
        super::qemu::exec_riscv64_modules(modules, main_module, main, args)
    }

    /// LP64D：f64 参数进入 fa0..fa7，容量由启动通道自身声明。
    fn exec_f64_args(&self, compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
        super::qemu::exec_riscv64_f64_args(compiled, args)
    }
}

/// QEMU aarch64 执行器（UART 结果 + semihosting 成功退出；见 `super::qemu_aarch64`）。
/// 本机无 QEMU 时返回错误，矩阵由工具探测报告 unavailable。
pub struct QemuAarch64Executor;

impl Executor for QemuAarch64Executor {
    fn name(&self) -> &str {
        "QEMU aarch64"
    }
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
        i64::MIN..=i64::MAX
    }

    fn supports_f64_result(&self) -> bool {
        true
    }
    fn exec_f64(&self, compiled: &CompiledArtifact) -> Result<f64, String> {
        super::qemu_aarch64::exec_aarch64_f64(compiled)
    }

    fn exec(&self, compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
        super::qemu_aarch64::exec_aarch64(compiled, args)
    }

    /// AAPCS64：f64 参数进 **d0..d7**（crt0 里用 `movz/movk` + `fmov dN, x9` 装）。
    fn exec_f64_args(&self, compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
        super::qemu_aarch64::exec_aarch64_f64_args(compiled, args)
    }

    fn exec_code(&self, code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
        super::qemu_aarch64::exec_aarch64_single_code(code, args)
    }
    fn exec_code_f64(&self, code: &CompiledFunction) -> Result<f64, String> {
        super::qemu_aarch64::exec_aarch64_code_f64(code)
    }
    fn exec_code_f64_args(&self, code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
        super::qemu_aarch64::exec_aarch64_code_f64_args(code, args)
    }

    fn exec_modules(
        &self,
        modules: &[&CompiledModule],
        main_module: usize,
        main: &str,
        args: &[u64],
    ) -> Result<u64, String> {
        super::qemu_aarch64::exec_aarch64_modules(modules, main_module, main, args)
    }
}

#[cfg(all(test, target_arch = "x86_64", windows))]
mod tests {
    // 整体限 windows：native_exec_add 只在 Windows x64（ABI 一致）执行——
    // Linux/macOS 的 x86_64 宿主上机器码按 Windows ABI 生成会崩（与
    // forge-codegen jit 测试同因），且 compile_add 在非 windows 无调用方
    // → `-D dead-code`（CI Clippy）报 unused。mod 级 cfg 保证三平台一致。
    use super::*;
    use code_forge::backend::CompileSession;
    use code_forge::prelude::*;

    fn compile_add() -> CompiledArtifact {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("add", TypeContext::new(), sig);
        let (_block, params) = b.create_block_here_with([(TypeId::I64, "a"), (TypeId::I64, "b")]);
        let s = b.iadd(params[0], params[1]);
        b.ret(&[s]);
        let func = b.finish().expect("build");
        CompileSession::new(code_forge::backend::x86::TargetMachine::new())
            .compile(&func)
            .expect("compile add")
    }

    #[test]
    fn native_exec_add() {
        let compiled = compile_add();
        let r = NativeExecutor.exec(&compiled, &[20, 22]).unwrap();
        assert_eq!(r, 42);
    }
}
