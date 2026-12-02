//! 验证配置是开放的步骤目录；新增目标只增加自己的步骤，不扩展 Rust 枚举。
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    version: u32,
    subsets: Vec<String>,
    steps: Vec<Step>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub id: String,
    pub description: String,
    pub groups: Vec<String>,
    pub command: Vec<String>,
    pub kind: Kind,
    #[serde(default)]
    pub platforms: Vec<Platform>,
    #[serde(default)]
    pub min_tests: u64,
    /// 这些矩阵必须各有逐项证据与至少一个真实执行，不由步骤名字隐含决定。
    #[serde(default)]
    pub matrices: Vec<String>,
    /// 这些矩阵明确只要求编译及用例校验；不能以机器码已执行的记录替代。
    #[serde(default)]
    pub compiled_matrices: Vec<String>,
    /// 资料或源码守卫必须完整交付 checked；不声明产物已编译或执行。
    #[serde(default)]
    pub checked_matrices: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Command,
    Test,
    Docs,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Platform {
    os: String,
    #[serde(default)]
    arch: Option<String>,
}

impl Step {
    pub fn supports(&self, os: &str, arch: &str) -> bool {
        self.platforms.is_empty()
            || self
                .platforms
                .iter()
                .any(|p| p.os == os && p.arch.as_deref().is_none_or(|a| a == arch))
    }
}

impl Plan {
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取门禁配置 {}", path.display()))?;
        Self::parse(&text)
    }
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let plan: Self = serde_json::from_str(text).context("解析门禁配置")?;
        if plan.version != 1 {
            bail!("不支持的门禁清单版本 {}", plan.version);
        }
        let mut subsets = HashSet::new();
        for subset in &plan.subsets {
            if !identity(subset) || !subsets.insert(subset) {
                bail!("非法或重复子集 {subset}");
            }
        }
        if !subsets.contains(&"all".to_string()) {
            bail!("清单必须声明 all 子集");
        }
        let mut ids = HashSet::new();
        for step in &plan.steps {
            if !identity(&step.id) || !ids.insert(&step.id) {
                bail!("非法或重复步骤身份 {}", step.id);
            }
            if step.description.trim().is_empty()
                || step.command.is_empty()
                || step.command[0].trim().is_empty()
                || step.command.iter().any(|a| a.contains('\0'))
            {
                bail!("步骤 {} 缺少描述或合法命令", step.id);
            }
            let mut groups = HashSet::new();
            if step.groups.is_empty()
                || step
                    .groups
                    .iter()
                    .any(|g| !subsets.contains(g) || !groups.insert(g))
            {
                bail!("步骤 {} 的子集不存在、为空或重复", step.id);
            }
            if step.kind == Kind::Test {
                if step.min_tests == 0
                    || step.command.first().map(String::as_str) != Some("cargo")
                    || step.command.get(1).map(String::as_str) != Some("test")
                {
                    bail!("测试步骤 {} 必须声明 cargo test 和非零 min_tests", step.id);
                }
                // 结果格式由 runner 唯一控制；调用者只能选测试、线程等语义参数。
                if step.command.iter().any(|a| {
                    a == "--no-run"
                        || a == "--list"
                        || a == "--format"
                        || a.starts_with("--format=")
                        || a == "--nocapture"
                        || a == "--no-capture"
                        || a == "--show-output"
                }) {
                    bail!("测试步骤 {} 不能覆盖执行或结果格式", step.id);
                }
            } else if step.min_tests != 0 {
                bail!("非测试步骤 {} 不能声明测试计数", step.id);
            }
            let mut matrices = HashSet::new();
            if ((!step.matrices.is_empty()
                || !step.compiled_matrices.is_empty()
                || !step.checked_matrices.is_empty())
                && step.kind != Kind::Test)
                || step
                    .matrices
                    .iter()
                    .chain(&step.compiled_matrices)
                    .chain(&step.checked_matrices)
                    .any(|m| m.trim().is_empty() || !matrices.insert(m))
            {
                bail!("步骤 {} 的必需矩阵为空、重复或用于非测试命令", step.id);
            }
            if step.platforms.iter().any(|p| {
                p.os.trim().is_empty() || p.arch.as_ref().is_some_and(|a| a.trim().is_empty())
            }) {
                bail!("步骤 {} 包含空平台约束", step.id);
            }
        }
        for subset in &plan.subsets {
            if !plan.steps.iter().any(|s| s.groups.contains(subset)) {
                bail!("空子集 {subset}");
            }
        }
        Ok(plan)
    }
    pub fn select(&self, subset: &str, names: &[String]) -> anyhow::Result<Vec<&Step>> {
        if names.is_empty() {
            if !self.subsets.iter().any(|s| s == subset) {
                bail!("未知门禁子集 {subset}");
            }
            return Ok(self
                .steps
                .iter()
                .filter(|s| s.groups.iter().any(|g| g == subset))
                .collect());
        }
        let mut seen = HashSet::new();
        for name in names {
            if !seen.insert(name) || !self.steps.iter().any(|s| &s.id == name) {
                bail!("未知或重复门禁步骤 {name}");
            }
        }
        Ok(self.steps.iter().filter(|s| seen.contains(&s.id)).collect())
    }
}
fn identity(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Passed,
    Failed,
    Skipped,
    Unsupported,
}

#[derive(Default, Serialize)]
pub(super) struct Counts {
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub filtered: u64,
    pub suites: u64,
}
#[derive(Serialize)]
pub(super) struct Result {
    pub step: String,
    pub status: Status,
    pub reason: String,
    pub exit_code: Option<i32>,
    pub seconds: f64,
    pub tests: Counts,
    pub log: String,
    pub omissions: Vec<String>,
    pub matrices: Vec<MatrixEvidence>,
}

#[derive(Serialize)]
pub(super) struct MatrixEvidence {
    pub test: String,
    pub report: forge_test_model::MatrixReport,
}

#[derive(Default, Serialize)]
pub(super) struct Report {
    pub ok: bool,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub unsupported: usize,
    pub steps: Vec<Result>,
}
impl Report {
    pub fn finish(&mut self) {
        self.passed = self
            .steps
            .iter()
            .filter(|s| s.status == Status::Passed)
            .count();
        self.failed = self
            .steps
            .iter()
            .filter(|s| s.status == Status::Failed)
            .count();
        self.skipped = self
            .steps
            .iter()
            .filter(|s| s.status == Status::Skipped)
            .count();
        self.unsupported = self
            .steps
            .iter()
            .filter(|s| s.status == Status::Unsupported)
            .count();
        self.ok = !self.steps.is_empty() && self.steps.iter().all(|s| s.status == Status::Passed);
    }
}

#[cfg(test)]
mod tests;
