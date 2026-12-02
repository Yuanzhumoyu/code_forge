//! 只有编译器明确返回 Unsupported 才记录能力缺口；执行、链接及断言错误始终失败。
use super::Outcome;
use code_forge::backend::CompileError;
use code_forge::prelude::IrError;

pub(super) enum CaseError {
    Unsupported(String),
    Failed(String),
}

impl CaseError {
    pub(super) fn outcome(self) -> Outcome {
        match self {
            Self::Unsupported(reason) => Outcome::Unsupported { reason },
            Self::Failed(reason) => Outcome::Failed { reason },
        }
    }
}

impl From<CompileError> for CaseError {
    fn from(error: CompileError) -> Self {
        // 不解析错误文本、op 名单或后端名；阶段和原始诊断完整保留。
        if matches!(error.ir_error(), IrError::Unsupported(_)) {
            Self::Unsupported(error.to_string())
        } else {
            Self::Failed(error.to_string())
        }
    }
}

impl From<String> for CaseError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}
