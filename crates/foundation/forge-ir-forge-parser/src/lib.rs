//! forge-text（Forge 人体工学方言）解析器 v1。
//!
//! 覆盖 `text::forge::print` 现有的核心输出：模块头、函数/声明、块与块参数、
//! 常量、算术/比较/转换/内存指令与 `ret`/`jmp`/`br`/`unreachable`。
//! 设计见 `docs/plans/forge-ir-text-syntax.md`；本 crate 只作 dev-dependency。

pub mod ast;
mod build;
use lalrpop_util::lalrpop_mod;

lalrpop_mod!(#[allow(clippy::all)] pub grammar, "/grammar.rs");
mod lexer;

use std::fmt;

#[derive(Debug, Clone)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// 解析整段 forge-text 并构建 `forge_ir::Module`。
pub fn parse_module(source: &str) -> Result<forge_ir::Module, Error> {
    use logos::Logos as _;
    let tokens: Vec<Result<(usize, lexer::Token, usize), lexer::LexError>> =
        lexer::Token::lexer(source)
            .spanned()
            .map(|(tok, span)| tok.map(|t| (span.start, t, span.end)))
            .collect();
    let items = grammar::ModuleParser::new()
        .parse(tokens)
        .map_err(|e| Error(format!("{e:?}")))?;
    build::build(items).map_err(|e| Error(e.to_string()))
}

/// Forge 人体工学文本模板：打印委托 forge-ir 的 Forge 打印器，解析走本 crate。
pub struct ForgeText;

impl forge_ir::text::Format<forge_ir::Module> for ForgeText {
    type Error = forge_ir::text::TextError;

    fn write<W: std::io::Write>(
        &self,
        module: &forge_ir::Module,
        _ctx: forge_ir::text::PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = forge_ir::text::forge::print::module_to_string(module);
        out.write_all(text.as_bytes())?;
        Ok(())
    }

    fn read<R: std::io::BufRead>(&self, mut src: R) -> Result<forge_ir::Module, Self::Error> {
        let mut text = String::new();
        src.read_to_string(&mut text)?;
        parse_module(&text).map_err(|e| forge_ir::text::TextError::Parse(e.to_string()))
    }
}

impl forge_ir::text::Format<forge_ir::Function> for ForgeText {
    type Error = forge_ir::text::TextError;

    fn write<W: std::io::Write>(
        &self,
        func: &forge_ir::Function,
        _ctx: forge_ir::text::PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = forge_ir::text::forge::print::function_to_string(func);
        out.write_all(text.as_bytes())?;
        Ok(())
    }

    fn read<R: std::io::BufRead>(&self, mut src: R) -> Result<forge_ir::Function, Self::Error> {
        let mut text = String::new();
        src.read_to_string(&mut text)?;
        let module =
            parse_module(&text).map_err(|e| forge_ir::text::TextError::Parse(e.to_string()))?;
        module
            .iter_functions()
            .next()
            .cloned()
            .ok_or_else(|| forge_ir::text::TextError::Parse("文本中没有函数".into()))
    }
}
