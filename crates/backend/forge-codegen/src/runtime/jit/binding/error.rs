//! JIT 绑定诊断，与句柄和调用适配器分离。
use crate::{IrError, pipeline::signature::JitType};

/// v32 绑定错误（使用错误归 `Semantic`，不进能力缺口台账）。
#[derive(Debug)]
pub enum JitBindError {
    Lookup(String),
    /// 宿主参照与产物整份计划不同；同名约定也可能含不同的寄存器绑定。
    HostAbiMismatch {
        expected: String,
        found: String,
    },
    HostAbiRevisionMismatch {
        expected: Option<String>,
        found: Option<String>,
    },
    HostLayoutMismatch {
        kind: &'static str,
        index: usize,
    },
    Variadic {
        name: String,
    },
    NotVariadic {
        name: String,
    },
    ParamCount {
        expected: usize,
        found: usize,
    },
    ParamType {
        kind: &'static str,
        index: usize,
        expected: JitType,
        found: JitType,
        hint: &'static str,
    },
    ReturnMismatch {
        kind: &'static str,
        expected: Vec<JitType>,
        found: Vec<JitType>,
    },
    UnsupportedAbi {
        reason: String,
    },
    /// 类型载体相同仍可能有不同的寄存器、栈偏移、扩展或隐藏参数契约。
    PlanMismatch,
    Memory(String),
}

impl std::fmt::Display for JitBindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JitBindError::Lookup(name) => write!(f, "JIT 函数 `{name}` 未装载"),
            JitBindError::HostAbiMismatch { expected, found } => {
                write!(
                    f,
                    "JIT 宿主 C ABI `{expected}` 与产物 `{found}` 的完整计划不一致"
                )
            }
            JitBindError::HostLayoutMismatch { kind, index } => {
                write!(f, "JIT 第 {index} 个{kind}的目标布局与 Rust 宿主布局不一致")
            }
            JitBindError::HostAbiRevisionMismatch { expected, found } => {
                write!(
                    f,
                    "JIT 宿主 ABI 修订 {:?} 与产物 {:?} 不一致",
                    expected.as_deref().unwrap_or("<unversioned>"),
                    found.as_deref().unwrap_or("<unversioned>")
                )
            }
            JitBindError::Variadic { name } => write!(
                f,
                "JIT 函数 `{name}` 是变参：请用 bind_variadic 或 bind_raw，bind 不表达 `...`"
            ),
            JitBindError::NotVariadic { name } => {
                write!(f, "JIT 函数 `{name}` 不是变参，不能 bind_variadic")
            }
            JitBindError::ParamCount { expected, found } => {
                write!(f, "JIT 形参个数不匹配：请求 {expected}，产物 {found}")
            }
            JitBindError::ParamType {
                kind,
                index,
                expected,
                found,
                hint,
            } => write!(
                f,
                "JIT {kind}第 {index} 个形参不匹配：请求 {expected:?}，产物 {found:?}（{hint}）"
            ),
            JitBindError::ReturnMismatch {
                kind,
                expected,
                found,
            } => write!(f, "JIT {kind}返回不匹配：请求 {expected:?}，产物 {found:?}"),
            JitBindError::UnsupportedAbi { reason } => write!(f, "JIT ABI 暂不支持：{reason}"),
            JitBindError::PlanMismatch => write!(f, "JIT 请求与产物的完整 ABI 落点不一致"),
            JitBindError::Memory(msg) => write!(f, "JIT 装载失败：{msg}"),
        }
    }
}

impl std::error::Error for JitBindError {}

impl From<JitBindError> for IrError {
    fn from(e: JitBindError) -> Self {
        IrError::Semantic(e.to_string())
    }
}
