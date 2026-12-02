//! ABI 修订是规则作者声明的精确契约标识，不是包版本或快照格式版本。
use serde::{Deserialize, Serialize};

/// 开放的修订标识：允许日期、规范版本、语言工具链版本或作者定义的令牌。
/// 不解释大小关系，不从 ISA／系统推断版本，也不把缺失版本当作通配符。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AbiRevision(String);

impl AbiRevision {
    pub fn new(value: impl Into<String>) -> Result<Self, String> {
        let value = value.into();
        if value.is_empty()
            || value.chars().any(char::is_whitespace)
            || value.chars().any(char::is_control)
        {
            return Err(
                "ABI revision must be a nonempty token without whitespace or control characters"
                    .into(),
            );
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for AbiRevision {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<AbiRevision> for String {
    fn from(value: AbiRevision) -> Self {
        value.0
    }
}

impl std::fmt::Display for AbiRevision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
