//! 核心 IR 数据模型：类型系统、常量、指令/操作码、函数与 CFG、构建器、附件与符号。
//!
//! 目录归类（2026-09-17）时从 `src/` 顶层移入。各类型的**公开路径**仍由 `lib.rs`
//! 扁平重导出（`forge_ir::Function` / `TypeId` / `Opcode` …）；模块路径为
//! `forge_ir::ir::{types, dfg, function, opcode, constant, …}`。

/// `INLINE_ASM` 缺口的**唯一构造点**：目标汇编目录、载体视图、修饰符与
/// 值形状的多处 fail-closed 共用同一身份（台账守卫要求非类别型缺口恰好一处）。
pub fn inline_asm_gap(detail: impl std::fmt::Display) -> crate::IrError {
    crate::IrError::capability("INLINE_ASM", detail)
}

pub mod alloca;
pub mod asm_branch;
pub mod atomic;
pub mod builder;
pub mod call;
pub mod comparison;
pub mod constant;
pub mod data_layout;
pub mod data_relocation;
pub mod dfg;
mod edge_args;
pub mod function;
pub mod immediate;
pub mod inst_flags;
pub mod mem_flags;
pub mod metadata;
pub mod opcode;
pub mod symbol;
pub mod terminator;
pub mod tls;
mod tls_model;
mod tls_relocation;
pub mod type_layout;
pub mod type_rules;
pub mod types;
pub mod vector_shuffle;
