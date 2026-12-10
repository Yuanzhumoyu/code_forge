//! 严格 LLVM 文本打印器（从 forge-ir 迁出；解析器在 `forge-ir-llvm`）。
//!
//! 唯一公共入口是 [`LlvmPrint`]（`forge_ir::text::Print<T>` 的实现）；
//! 内部格式化实现保持私有，跨 crate 复用的少量工具经 [`support`] 暴露。
//!
//! 本 crate 只做打印，普通依赖图不含 `logos`/`lalrpop`。
//!
//! 输出 **LLVM canonical 文本**（可被 `clang -x ir`/`llc` 解析的语法）：
//! 块标签在定义处写 `"entry":`（引用处 `%entry`）、浮点类型写
//! `half/float/double/fp128/bfloat`。标准 IR 与 `forge-ir-llvm` 解析器双向
//! round-trip：parse → display → parse 结构等价（见该 crate 的
//! `tests/display_llvm.rs`）。
//! 约定：iconst/undef/poison 内联为操作数字面量（不输出指令行）；
//! 非入口块参数以块首 `phi` 输出（入口参数由 `define` 头绑定）；
//! Nop tombstone 省略；名字由 `NameResolver` 消歧（%x/%x_1），参数名优先
//! value_names 绑定。
//! 扩展：Forge 专有构造（`asm_br`、非标准浮点格式 `f<exp>_<mant>` 等）没有
//! LLVM 对应，仍按扩展文本输出。

mod attrs;
mod blocks;
mod consts;
mod dfg;
mod function;
mod global_init;
mod global_render;
mod insts;
mod metadata;
mod module;
mod names;
mod quote;
mod terminator;
mod typefmt;

#[cfg(test)]
mod tests;

/// 供其他文本实现复用的纯格式化工具（不是公共文本 API）。
pub mod support {
    pub use crate::metadata::{attached_metadata_text, inst_metadata_text, metadata_defs_text};
    pub use crate::typefmt::fmt_llvm_type;

    pub mod global_init {
        pub use crate::global_init::format;
    }
}

use forge_ir::text::{Print, PrintCtx, TextError};
use std::io;

/// 严格 LLVM 文本打印器。
pub struct LlvmPrint;

impl Print<forge_ir::Module> for LlvmPrint {
    type Error = TextError;

    fn write<W: io::Write>(
        &self,
        module: &forge_ir::Module,
        _ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = crate::module::LlvmModuleDisplay(module).to_string();
        out.write_all(text.as_bytes())?;
        Ok(())
    }
}

impl Print<forge_ir::Function> for LlvmPrint {
    type Error = TextError;

    fn write<W: io::Write>(
        &self,
        func: &forge_ir::Function,
        _ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = crate::function::function_to_string(func);
        out.write_all(text.as_bytes())?;
        Ok(())
    }
}
