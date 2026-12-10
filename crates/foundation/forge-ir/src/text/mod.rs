//! 文本层：LLVM 文本 IR 的**打印机**（S1.1 起解析器在独立 crate）。
//!
//! - [`display`]：`impl Display for Module` 等打印路径；
//! - [`llvm`]：严格 LLVM 文本的显式打印入口（`text::llvm::print`）；
//! - [`names`]：Opcode → LLVM 文本名的拼装（打印侧，不依赖解析器）。
//!
//! 解析器（logos + lalrpop）已移入 `forge-ir-llvm-parser`，只作 dev-dependency；
//! 本 crate 的普通依赖图不再含 `logos`/`lalrpop`。

pub mod api;
pub use api::{Format, PrintCtx, TextError, TextTarget};
pub mod display;
pub mod forge;
pub mod llvm;
pub mod names;

pub use forge::print::function_to_string;
