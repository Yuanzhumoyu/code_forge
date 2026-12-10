//! 文本层**抽象**：只有 [`api`]（`Print`/`Parse`/`TextTarget`/`PrintCtx`/
//! `TextError`/`TextExt`）与目标类型 `Module`/`Function`。
//!
//! 具体方言的打印器与解析器都已移出本 crate：
//!
//! - 打印：`forge-ir-llvm-text`（`LlvmPrint`）与 `forge-ir-forge-text`
//!   （`ForgePrint`）；
//! - 解析：`forge-ir-llvm`（`LlvmParser`）与 `forge-ir-forge`（`ForgeParser`）。
//!
//! 因此本 crate 的依赖图不含 `logos`/`lalrpop`，也不再有 `Display for Module`。

pub mod api;
pub use api::{Parse, Print, PrintCtx, TextError, TextExt, TextTarget};
