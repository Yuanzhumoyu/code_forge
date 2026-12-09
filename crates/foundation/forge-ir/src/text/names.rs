//! LLVM 文本名拼装（**打印侧**，S1.1 P0）。
//!
//! 本模块只服务 `text::display`：把 `Opcode` 还原成 LLVM 文本名。它不依赖
//! 解析器（`text::parser`），因此解析器拆成独立 crate 后，display 仍留在
//! forge-ir 核心。
//!
//! base 名来自 `ops.toml` 的 `llvm` 字段；`Icmp`/`Fcmp` 的条件从 `immediates`
//! 取（`Immediate::IntCC`/`FloatCC`）。条件缺失（IR 未过 verifier 的
//! `MissingCondImmediate`）时打印 `icmp <cond?>`——**响亮地**暴露坏 IR，
//! 而不是静默省略条件（省略会让输出看起来合法）。

use crate::ir::immediate::Immediate;
use crate::ir::opcode::{CondKind, Opcode};

/// forge Opcode → LLVM 指令名（display 用）。
///
/// 转换/向量指令的精确文本由 display 层按操作数类型补全；本函数只给助记符
/// 与（比较指令的）条件后缀。
pub fn llvm_mnemonic(op: &Opcode, immediates: &[Immediate]) -> String {
    let base = op.info().llvm;
    match op.cond_kind() {
        Some(CondKind::IntCC) => match immediates.iter().find_map(Immediate::as_int_cc) {
            Some(cc) => format!("{base} {}", cc.mnemonic()),
            None => format!("{base} <cond?>"),
        },
        Some(CondKind::FloatCC) => match immediates.iter().find_map(Immediate::as_float_cc) {
            Some(cc) => format!("{base} {}", cc.mnemonic()),
            None => format!("{base} <cond?>"),
        },
        None => base.to_string(),
    }
}
