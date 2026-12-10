//! 文本方言抽象：打印与解析**按方向拆开**，面向 `io::Write` / `io::BufRead`，
//! 不绑定 `String`。
//!
//! 打印器（`Print`）住在 `forge-ir-llvm-text` / `forge-ir-forge-text`，解析器
//! （`Parse`）住在 `forge-ir-llvm` / `forge-ir-forge`——本 crate 只定义抽象与
//! 人体工学扩展，不依赖任何具体方言。

use crate::{Function, Module};
use std::fmt;
use std::io;

/// 可被文本化的对象（封闭集合：Module 与 Function）。
pub trait TextTarget: Sized {}

impl TextTarget for Module {}
impl TextTarget for Function {}

/// 打印上下文：Module 忽略；Function 用它取模块名/metadata 等上下文。
#[derive(Clone, Copy, Default)]
pub struct PrintCtx<'a> {
    pub module: Option<&'a Module>,
}

impl PrintCtx<'static> {
    /// 无模块上下文（Module 打印；或不需要模块名的 Function 打印）。
    pub const NONE: Self = Self { module: None };
}

/// 文本打印器：对 Module / Function 各实现一次。
pub trait Print<T: TextTarget>: 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    /// 打印到任意 `io::Write`（File / Vec<u8> / stdout）。
    fn write<W: io::Write>(
        &self,
        target: &T,
        ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error>;

    /// 便捷包装：String 只是 `Vec<u8>` + UTF-8 校验，不是契约。
    fn to_string(&self, target: &T, ctx: PrintCtx<'_>) -> Result<String, Self::Error> {
        let mut buf = Vec::new();
        self.write(target, ctx, &mut buf)?;
        Ok(String::from_utf8(buf).expect("文本打印必须输出 UTF-8"))
    }
}

/// 文本解析器：对 Module / Function 各实现一次。
pub trait Parse<T: TextTarget>: 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    /// 从任意 `io::BufRead` 解析（File / Cursor / stdin）。
    fn read<R: io::BufRead>(&self, src: R) -> Result<T, Self::Error>;

    /// 便捷包装：`&str` 只是内存里的字节流。
    fn parse_str(&self, src: &str) -> Result<T, Self::Error> {
        self.read(io::Cursor::new(src.as_bytes()))
    }
}

/// 方言无关的统一错误：IO、语法解析、打印三类。
#[derive(Debug)]
pub enum TextError {
    Io(io::Error),
    Parse(String),
    Print(crate::IrError),
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "文本 IO 错误：{e}"),
            Self::Parse(e) => write!(f, "文本解析错误：{e}"),
            Self::Print(e) => write!(f, "文本打印错误：{e}"),
        }
    }
}

impl std::error::Error for TextError {}

impl From<io::Error> for TextError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<crate::IrError> for TextError {
    fn from(e: crate::IrError) -> Self {
        Self::Print(e)
    }
}

/// 人体工学扩展：`module.write_with(&LlvmPrint, out)` /
/// `Module::read_with(&LlvmParser, src)` / `func.to_text(&ForgePrint)`，
/// 不需要 turbofish 指定目标类型。
pub trait TextExt: TextTarget {
    fn write_with<P: Print<Self>, W: io::Write>(
        &self,
        printer: &P,
        out: &mut W,
    ) -> Result<(), P::Error> {
        printer.write(self, PrintCtx::NONE, out)
    }

    fn to_text<P: Print<Self>>(&self, printer: &P) -> Result<String, P::Error> {
        printer.to_string(self, PrintCtx::NONE)
    }

    fn read_with<P: Parse<Self>, R: io::BufRead>(parser: &P, src: R) -> Result<Self, P::Error> {
        parser.read(src)
    }
}

impl<T: TextTarget> TextExt for T {}
