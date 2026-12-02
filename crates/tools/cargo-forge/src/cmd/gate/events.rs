//! libtest 事件是测试计数的事实源。套件必须完整结束，不能凭一行 passed 文本放行。
use super::model::{Counts, MatrixEvidence};
use anyhow::{Context, bail};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Events {
    pub counts: Counts,
    pub omissions: Vec<String>,
    pub matrices: Vec<MatrixEvidence>,
    suite: Option<Suite>,
}
#[derive(Default)]
struct Suite {
    expected: u64,
    started: HashSet<String>,
    finished: HashSet<String>,
    passed: u64,
    failed: u64,
    ignored: u64,
}

impl Events {
    pub fn line(&mut self, line: &str) -> anyhow::Result<()> {
        if !line.trim_start().starts_with('{') {
            return Ok(());
        }
        let value: Value = serde_json::from_str(line).context("损坏的测试事件 JSON")?;
        let event = value["event"].as_str().unwrap_or_default();
        match value["type"].as_str() {
            Some("suite") if event == "started" => {
                if self.suite.is_some() {
                    bail!("前一测试套件尚未结束");
                }
                self.suite = Some(Suite {
                    expected: number(&value, "test_count")?,
                    ..Default::default()
                });
            }
            Some("test") => {
                let suite = self.suite.as_mut().context("测试事件缺少套件起点")?;
                let name = value["name"].as_str().context("测试事件缺少名字")?;
                match event {
                    "started" => {
                        if !suite.started.insert(name.into()) || suite.finished.contains(name) {
                            bail!("重复开始测试 {name}");
                        }
                    }
                    // libtest 对长时间运行的测试发送提醒；它不结束测试也不计数。
                    "timeout" => {
                        if !suite.started.contains(name) {
                            bail!("超时提醒缺少正在执行的测试 {name}");
                        }
                    }
                    "ok" | "failed" | "ignored" => {
                        // libtest 忽略项可以不经过 started，必须保留为未执行证据。
                        if !suite.finished.insert(name.into())
                            || (event != "ignored" && !suite.started.remove(name))
                        {
                            bail!("重复或没有起点的测试结果 {name}");
                        }
                        suite.started.remove(name);
                        match event {
                            "ok" => suite.passed += 1,
                            "failed" => suite.failed += 1,
                            _ => {
                                suite.ignored += 1;
                                let reason = value["message"].as_str().unwrap_or("未声明原因");
                                self.omissions.push(format!("ignored: {name}: {reason}"));
                            }
                        }
                        // 测试代码提前返回仍会以 ok 结束；明确的缺测标记属于
                        // 拒绝证据，不能把捕获输出中的缺测当作实际执行。
                        for text in [value["stdout"].as_str(), value["stderr"].as_str()]
                            .into_iter()
                            .flatten()
                        {
                            for line in text.lines() {
                                if let Some(report) =
                                    forge_test_model::MatrixReport::from_event_line(line)
                                        .map_err(anyhow::Error::msg)?
                                {
                                    if self
                                        .matrices
                                        .iter()
                                        .any(|m| m.test == name && m.report.matrix == report.matrix)
                                    {
                                        bail!("测试 {name} 重复报告矩阵 {}", report.matrix);
                                    }
                                    for case in &report.cases {
                                        use forge_test_model::Outcome;
                                        if let Outcome::Unsupported { reason }
                                        | Outcome::Unavailable { reason } = &case.outcome
                                        {
                                            self.omissions.push(format!(
                                                "{name}/{}: {}: {reason}",
                                                report.matrix, case.name
                                            ));
                                        }
                                    }
                                    self.matrices.push(MatrixEvidence {
                                        test: name.into(),
                                        report,
                                    });
                                } else if missing_execution(line) {
                                    self.omissions.push(format!("{name}: {line}"));
                                }
                            }
                        }
                    }
                    _ => bail!("未知测试事件 {event}"),
                }
            }
            Some("suite") if event == "ok" || event == "failed" => {
                let suite = self.suite.take().context("套件结果缺少起点")?;
                let passed = number(&value, "passed")?;
                let failed = number(&value, "failed")?;
                let ignored = number(&value, "ignored")?;
                let measured = number(&value, "measured")?;
                if !suite.started.is_empty()
                    || suite.finished.len() as u64 != suite.expected
                    || (passed, failed, ignored) != (suite.passed, suite.failed, suite.ignored)
                    || measured != 0
                    || (event == "ok") != (failed == 0)
                {
                    bail!("套件汇总与逐测试执行记录不一致");
                }
                self.counts.passed = self
                    .counts
                    .passed
                    .checked_add(passed)
                    .context("测试计数溢出")?;
                self.counts.failed = self
                    .counts
                    .failed
                    .checked_add(failed)
                    .context("测试计数溢出")?;
                self.counts.ignored = self
                    .counts
                    .ignored
                    .checked_add(ignored)
                    .context("测试计数溢出")?;
                self.counts.filtered = self
                    .counts
                    .filtered
                    .checked_add(number(&value, "filtered_out")?)
                    .context("测试计数溢出")?;
                self.counts.suites += 1;
            }
            Some("suite") | Some("bench") => bail!("测试步骤收到不支持的事件 {event}"),
            _ => {}
        }
        Ok(())
    }
    pub fn finish(&self, minimum: u64) -> anyhow::Result<()> {
        if self.suite.is_some() {
            bail!("测试套件没有结束事件");
        }
        if self.counts.suites == 0 || self.counts.passed < minimum {
            bail!(
                "实际通过 {} 项，要求至少 {minimum} 项；完成套件 {} 个",
                self.counts.passed,
                self.counts.suites
            );
        }
        if self.counts.failed != 0 {
            bail!("存在失败测试");
        }
        // 即使外层测试错误地返回 ok，矩阵内部失败也必须使步骤失败。
        if self.matrices.iter().any(|m| m.report.counts().failed != 0) {
            bail!("存在失败矩阵用例");
        }
        Ok(())
    }

    pub fn require_matrices(&self, required: &[String]) -> anyhow::Result<()> {
        // 执行、编译及资料验证共用逐项完整性契约，部分执行不能满足整个矩阵。
        self.require_complete(required, &forge_test_model::Outcome::Executed)
    }

    /// 对象或编码参照只交付编译证据；每项都必须完成，执行声明不充当编译声明。
    pub fn require_compiled_matrices(&self, required: &[String]) -> anyhow::Result<()> {
        self.require_complete(required, &forge_test_model::Outcome::Compiled)
    }

    pub fn require_checked_matrices(&self, required: &[String]) -> anyhow::Result<()> {
        self.require_complete(required, &forge_test_model::Outcome::Checked)
    }

    fn require_complete(
        &self,
        required: &[String],
        outcome: &forge_test_model::Outcome,
    ) -> anyhow::Result<()> {
        for name in required {
            let records: Vec<_> = self
                .matrices
                .iter()
                .filter(|m| &m.report.matrix == name)
                .collect();
            if records.is_empty()
                || records
                    .iter()
                    .any(|m| m.report.cases.iter().any(|case| &case.outcome != outcome))
            {
                bail!("必需矩阵 {name} 缺少证据或有未完成的 {outcome:?} 验证");
            }
        }
        Ok(())
    }
}
fn number(value: &Value, field: &str) -> anyhow::Result<u64> {
    value[field]
        .as_u64()
        .with_context(|| format!("测试汇总缺少合法 {field}"))
}
fn missing_execution(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("SKIP")
        || line.starts_with("[skip]")
        || line.starts_with("ASM-EXEC-SKIP")
        || line.starts_with("ASM-CORPUS-MISSING")
        || line.starts_with("MATRIX-SKIP")
        || line.starts_with("UNSUPPORTED")
        || (line.starts_with('[') && line.contains("] SKIP"))
}

#[cfg(test)]
mod tests;
