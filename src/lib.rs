//! # Code Forge — specification-driven compiler infrastructure
//!
//! Write a **language grammar** file and an **ISA TOML** file, get a working compiler
//! frontend and backend with JIT execution.
//!
//! ## Architecture
//!
//! ```text
//! ┌─────────────────┐  ┌──────────────────┐
//! │ forge-grammar   │  │ forge-dsl        │
//! │ (parser/CST)    │  │ (TOML→Rust code) │
//! └────────┬────────┘  └────────┬─────────┘
//!          │                    │
//! ┌────────▼────────────────────▼─────────┐
//! │           forge-codegen               │
//! │  (lowering, regalloc, emit, JIT)      │
//! └────────┬──────────────────────────────┘
//!          │
//! ┌────────▼────────┐  ┌──────────────────┐
//! │   forge-opt     │  │   forge-ir       │
//! │   (15+ passes)  │  │   (SSA IR types) │
//! └─────────────────┘  └──────────────────┘
//! ```
//!

// README 本文就是文档测试的输入，避免另抄一个已更新的示例掩盖首页失效。
// 首页明确选择 x86_64 后端；只有对应宿主才纳入执行，专用门禁另要求非零测试数。
#![cfg_attr(
    all(feature = "jit", target_arch = "x86_64"),
    doc = include_str!("../README.md")
)]

// ============================================================
// Re-export all forge-* crates
// ============================================================
pub use forge_codegen as backend;
pub use forge_dsl;
pub use forge_grammar;
pub use forge_ir as ir;
pub use forge_isa_runtime;
pub use forge_isa_runtime::mem;
pub use forge_opt as optimize;

/// 仅供 ISA-DSL 生成物内部使用的运行时支撑符号（不构成面向最终用户的公开 API）。
#[doc(hidden)]
pub mod __dsl_runtime {
    pub use forge_codegen::{EncodeError, RelocPatcher};
    pub use forge_ir as ir;
    pub use forge_isa_runtime as runtime;
    pub use smallvec;
}

// 常用编译产物与 JIT 门面导出
#[cfg(feature = "jit")]
pub use forge_codegen::jit;
pub use forge_codegen::{
    CompileContext, CompileError, CompileOptions, CompileSession, CompiledFunction, CompiledModule,
    EncodeError, RelocKind, RelocPatcher, Relocation, RelocationTarget, SymbolRef, TargetMachine,
};
pub use forge_opt::OptimizationLevel;

// Optional tools
#[cfg(feature = "object-file")]
pub use forge_object;
#[cfg(feature = "plugins")]
pub use forge_plugin;

/// 一站式 AOT 对象文件导出扩展（启用 `object-file` feature 可用）。
#[cfg(feature = "object-file")]
pub mod aot {
    use crate::backend::CompiledModule;
    use crate::ir::IrError;
    pub use forge_object::{DebugSection, TargetConfig};

    /// 为 `CompiledModule` 提供一步导出 ELF / PE / Mach-O 字节流的扩展方法。
    pub trait CompiledModuleObjectExt {
        /// 将已编译模块导出为完整的可重定位对象文件字节流（不含额外调试段）。
        fn emit_object(&self) -> Result<Vec<u8>, IrError>;

        /// 将已编译模块连同附加调试段导出为可重定位对象文件字节流。
        fn emit_object_with_debug(&self, debug: &[DebugSection]) -> Result<Vec<u8>, IrError>;
    }

    impl CompiledModuleObjectExt for CompiledModule {
        fn emit_object(&self) -> Result<Vec<u8>, IrError> {
            forge_object::write_module(self, &[])
        }

        fn emit_object_with_debug(&self, debug: &[DebugSection]) -> Result<Vec<u8>, IrError> {
            forge_object::write_module(self, debug)
        }
    }
}

/// IR 文本打印与解析人体工学扩展（按 feature 按需启用，不拉入默认冷构建依赖图）。
#[cfg(any(feature = "ir-text", feature = "ir-parse", feature = "llvm-ir"))]
pub mod ir_text {
    use crate::ir::text::{Print, PrintCtx, TextError};
    use crate::ir::{Function, Module};

    /// 为 `Module` 提供一键文本渲染与解析扩展方法。
    pub trait ModuleTextExt {
        #[cfg(feature = "ir-text")]
        fn to_forge_text(&self) -> Result<String, TextError>;

        #[cfg(feature = "ir-text")]
        fn to_llvm_text(&self) -> Result<String, TextError>;

        #[cfg(feature = "ir-parse")]
        fn parse_forge(source: &str) -> Result<Module, TextError>;

        #[cfg(feature = "llvm-ir")]
        fn parse_llvm(source: &str) -> Result<Module, TextError>;
    }

    impl ModuleTextExt for Module {
        #[cfg(feature = "ir-text")]
        fn to_forge_text(&self) -> Result<String, TextError> {
            let mut buf = Vec::new();
            forge_ir_forge_text::ForgePrint.write(self, PrintCtx::default(), &mut buf)?;
            Ok(String::from_utf8(buf).expect("ForgePrint output is UTF-8"))
        }

        #[cfg(feature = "ir-text")]
        fn to_llvm_text(&self) -> Result<String, TextError> {
            let mut buf = Vec::new();
            forge_ir_llvm_text::LlvmPrint.write(self, PrintCtx::default(), &mut buf)?;
            Ok(String::from_utf8(buf).expect("LlvmPrint output is UTF-8"))
        }

        #[cfg(feature = "ir-parse")]
        fn parse_forge(source: &str) -> Result<Module, TextError> {
            use crate::ir::text::Parse;
            forge_ir_forge::ForgeParser.parse_str(source)
        }

        #[cfg(feature = "llvm-ir")]
        fn parse_llvm(source: &str) -> Result<Module, TextError> {
            use crate::ir::text::Parse;
            forge_ir_llvm::LlvmParser.parse_str(source)
        }
    }

    /// 为单函数提供便捷文本渲染扩展。
    #[cfg(feature = "ir-text")]
    pub trait FunctionTextExt {
        fn to_forge_text(&self) -> Result<String, TextError>;
        fn to_llvm_text(&self) -> Result<String, TextError>;
    }

    #[cfg(feature = "ir-text")]
    impl FunctionTextExt for Function {
        fn to_forge_text(&self) -> Result<String, TextError> {
            let mut buf = Vec::new();
            forge_ir_forge_text::ForgePrint.write(self, PrintCtx::default(), &mut buf)?;
            Ok(String::from_utf8(buf).expect("ForgePrint output is UTF-8"))
        }

        fn to_llvm_text(&self) -> Result<String, TextError> {
            let mut buf = Vec::new();
            forge_ir_llvm_text::LlvmPrint.write(self, PrintCtx::default(), &mut buf)?;
            Ok(String::from_utf8(buf).expect("LlvmPrint output is UTF-8"))
        }
    }
}

// ============================================================
// Convenience prelude
// ============================================================
pub mod prelude {
    #[cfg(feature = "object-file")]
    pub use crate::aot::CompiledModuleObjectExt;
    #[cfg(feature = "ir-text")]
    pub use crate::ir_text::FunctionTextExt;
    #[cfg(any(feature = "ir-text", feature = "ir-parse", feature = "llvm-ir"))]
    pub use crate::ir_text::ModuleTextExt;
    #[cfg(feature = "jit")]
    pub use forge_codegen::jit::{JitBindError, JitFn, JitLoader};
    pub use forge_codegen::{
        CompileContext, CompileError, CompileOptions, CompileSession, CompiledFunction,
        CompiledModule, TargetMachine,
    };
    pub use forge_ir::ir::mem_flags::MemFlags;
    pub use forge_ir::{
        AtomicRmwOp, Block, CallConvId, DataLayout, FloatCC, FuncRef, Function, FunctionBuilder,
        FunctionSignature, GlobalId, GlobalVariable, IntCC, IrError, Module, Opcode, Ordering,
        TypeContext, TypeId, Value,
    };
    pub use forge_opt::{OptimizationLevel, OptimizerOptions, PassManager};
}
