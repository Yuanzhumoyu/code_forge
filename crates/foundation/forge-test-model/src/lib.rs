//! 测试结果协议只描述实际发生的工作，不依赖编译器、ISA 或执行工具目录。
//! 外层 libtest 的 ok 不能替代矩阵内部证据；编译成功也不能计作执行成功。
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const EVENT_PREFIX: &str = "FORGE-TEST-EVENT ";

mod execution;
pub use execution::report_test;
pub mod filesystem;
pub mod sysroot;
pub mod tools;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    /// 产物已执行，且用例断言通过。
    Executed,
    /// 本用例明确只要求编译；未执行产物。
    Compiled,
    /// 资料或源码的验证已经完整完成，不声明编译或执行生成的产物。
    Checked,
    /// 后端或执行通道缺少所需能力。
    Unsupported {
        reason: String,
    },
    /// 能力可用性未验证，例如缺少执行工具；不得推断后端不支持。
    Unavailable {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseResult {
    pub name: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatrixReport {
    version: u32,
    pub matrix: String,
    pub cases: Vec<CaseResult>,
}

#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub executed: usize,
    pub compiled: usize,
    pub checked: usize,
    pub unsupported: usize,
    pub unavailable: usize,
    pub failed: usize,
}

impl MatrixReport {
    pub fn new(matrix: impl Into<String>, cases: Vec<CaseResult>) -> Result<Self, String> {
        let report = Self {
            version: 1,
            matrix: matrix.into(),
            cases,
        };
        report.validate()?;
        Ok(report)
    }

    /// 生产者与消费端都检查结构，不以摘要计数替代逐项结果。
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.matrix.trim().is_empty() || self.cases.is_empty() {
            return Err("矩阵版本、名称或用例清单非法".into());
        }
        let mut names = HashSet::new();
        for case in &self.cases {
            if case.name.trim().is_empty() || !names.insert(&case.name) {
                return Err(format!(
                    "矩阵 {} 用例名称为空或重复：{}",
                    self.matrix, case.name
                ));
            }
            match &case.outcome {
                Outcome::Unsupported { reason }
                | Outcome::Unavailable { reason }
                | Outcome::Failed { reason }
                    if reason.trim().is_empty() =>
                {
                    return Err(format!("用例 {} 缺少原因", case.name));
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for case in &self.cases {
            match case.outcome {
                Outcome::Executed => counts.executed += 1,
                Outcome::Compiled => counts.compiled += 1,
                Outcome::Checked => counts.checked += 1,
                Outcome::Unsupported { .. } => counts.unsupported += 1,
                Outcome::Unavailable { .. } => counts.unavailable += 1,
                Outcome::Failed { .. } => counts.failed += 1,
            }
        }
        counts
    }

    pub fn event_line(&self) -> Result<String, String> {
        self.validate()?;
        serde_json::to_string(self)
            .map(|json| format!("{EVENT_PREFIX}{json}"))
            .map_err(|e| e.to_string())
    }

    /// 没有协议前缀的文本属于普通测试输出；声明协议但损坏的记录必须失败。
    pub fn from_event_line(line: &str) -> Result<Option<Self>, String> {
        let Some(json) = line.trim().strip_prefix(EVENT_PREFIX) else {
            return Ok(None);
        };
        let report: Self = serde_json::from_str(json).map_err(|e| format!("矩阵事件损坏：{e}"))?;
        report.validate()?;
        Ok(Some(report))
    }
}

#[cfg(test)]
mod tests;
