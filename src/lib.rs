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
pub use smallvec;

// Module re-exports for DSL-generated code (ISA-DSL 唯一语法；encode/asm 由
// ISA-DSL 生成模块内联实现，无需 forge-asm 运行时)
pub use forge_codegen::EncodeError;
pub use forge_codegen::RelocPatcher;
#[cfg(feature = "jit")]
pub use forge_codegen::jit;
pub use forge_codegen::{
    AddressBase, AllocResult, CompiledFunction, RelocKind, Relocation, RelocationTarget, SymbolRef,
};

// Optional tools
#[cfg(feature = "object-file")]
pub use forge_object;
#[cfg(feature = "plugins")]
pub use forge_plugin;

// ============================================================
// Convenience prelude
// ============================================================
pub mod prelude {
    pub use forge_codegen::prelude::*;
    pub use forge_ir::*;
    pub use forge_opt::*;
}
