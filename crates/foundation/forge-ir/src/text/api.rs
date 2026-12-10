//! 文本方言抽象：`Format<T>` 按目标类型（Module/Function）参数化，
//! 打印/解析都面向 `io::Write` / `io::BufRead`，不绑定 `String`。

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

/// 方言模板：对 Module / Function 各实现一次。
pub trait Format<T: TextTarget>: 'static {
    type Error: std::error::Error + Send + Sync + 'static;

    /// 打印到任意 `io::Write`（File / Vec<u8> / stdout）。
    fn write<W: io::Write>(
        &self,
        target: &T,
        ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error>;

    /// 从任意 `io::BufRead` 解析（File / Cursor / stdin）。
    fn read<R: io::BufRead>(&self, src: R) -> Result<T, Self::Error>;

    /// 便捷包装：String 只是 `Vec<u8>` + UTF-8 校验，不是契约。
    fn to_string(&self, target: &T, ctx: PrintCtx<'_>) -> Result<String, Self::Error> {
        let mut buf = Vec::new();
        self.write(target, ctx, &mut buf)?;
        Ok(String::from_utf8(buf).expect("文本打印必须输出 UTF-8"))
    }

    fn from_str(&self, src: &str) -> Result<T, Self::Error> {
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
