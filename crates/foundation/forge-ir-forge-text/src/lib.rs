//! Forge 人体工学文本打印器（从 forge-ir 迁出；解析器在 `forge-ir-forge`）。
//!
//! 唯一对外入口是 [`ForgePrint`]（`forge_ir::text::Print<T>` 的实现）。

mod attrs;
mod common;
mod consts;
mod function;
mod module;
mod names;
mod prelude;

use forge_ir::text::{Print, PrintCtx, TextError};
use std::io;

/// Forge 人体工学文本打印器。
pub struct ForgePrint;

impl Print<forge_ir::Module> for ForgePrint {
    type Error = TextError;

    fn write<W: io::Write>(
        &self,
        module: &forge_ir::Module,
        _ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = module::render_module(module);
        out.write_all(text.as_bytes())?;
        Ok(())
    }
}

impl Print<forge_ir::Function> for ForgePrint {
    type Error = TextError;

    fn write<W: io::Write>(
        &self,
        func: &forge_ir::Function,
        _ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = function::render_function(func);
        out.write_all(text.as_bytes())?;
        Ok(())
    }
}
