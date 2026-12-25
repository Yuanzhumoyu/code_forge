//! 宿主 ABI 申报探测：`isa/manifest.toml` 的 `host_abi[].when` 对**当前宿主**求值。
//!
//! 原生执行矩阵只在目标机实例申报了宿主 ABI 时才可能存在（`TargetMachine::host_abi`
//! 由同一份 `when` 条件生成）。本模块用 `rustc --print cfg` 取得真实宿主 cfg，
//! 不复制平台名单；manifest 与编译器是单一事实源。

use anyhow::{Context, bail};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

#[derive(serde::Deserialize)]
struct Manifest {
    #[serde(default)]
    isa: Vec<Entry>,
}

#[derive(serde::Deserialize)]
struct Entry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    host_abi: Vec<HostAbi>,
}

#[derive(serde::Deserialize)]
struct HostAbi {
    when: String,
    #[serde(default)]
    convention: String,
}

/// 当前宿主是否由 manifest 申报了任一宿主 ABI。
///
/// `false` ⇒ 任何目标机在本平台都不会报告 `host_abi`，原生执行矩阵无从产生；
/// 调用方据此把“必须 Executed”的原生矩阵要求视为不可得（Checked 矩阵仍全量必需）。
pub(super) fn declared(root: &Path) -> anyhow::Result<bool> {
    Ok(!matched_for_toolchain(root, None)?.is_empty())
}

/// 查询 `isa/manifest.toml` 中匹配当前宿主的 `(isa_name, convention)` 声明列表。
///
/// 若传入 `toolchain`（如 `"+nightly-..."`），则用该工具链执行 `rustc --print cfg`，
/// 保证 `doctor` 与 `gate` 共享同一份声明式宿主 ABI 判定，零平台硬编码。
pub(crate) fn matched_for_toolchain(
    root: &Path,
    toolchain: Option<&str>,
) -> anyhow::Result<Vec<(String, String)>> {
    let text = std::fs::read_to_string(root.join("isa/manifest.toml"))
        .context("读不到 isa/manifest.toml")?;
    let manifest: Manifest = toml::from_str(&text).context("解析 isa/manifest.toml")?;
    let cfgs = host_cfgs(toolchain)?;
    let mut matched = Vec::new();
    for entry in &manifest.isa {
        for host in &entry.host_abi {
            if evaluate(&host.when, &cfgs).unwrap_or(false) {
                matched.push((entry.name.clone(), host.convention.clone()));
            }
        }
    }
    Ok(matched)
}

/// `rustc --print cfg` 的原始事实：键 → 值集合（无值谓词如 `unix` 记为键存在）。
fn host_cfgs(toolchain: Option<&str>) -> anyhow::Result<Cfgs> {
    let mut cmd = Command::new("rustc");
    if let Some(tc) = toolchain {
        cmd.arg(tc);
    }
    let output = cmd
        .args(["--print", "cfg"])
        .output()
        .context("启动 rustc --print cfg")?;
    if !output.status.success() {
        bail!(
            "rustc --print cfg 失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let mut cfgs = Cfgs::default();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line.split_once('=') {
            Some((key, value)) => {
                let value = value.trim().trim_matches('"');
                cfgs.values
                    .entry(key.trim().to_string())
                    .or_default()
                    .push(value.to_string());
            }
            None => {
                cfgs.bare.insert(line.to_string());
            }
        }
    }
    Ok(cfgs)
}

#[derive(Default)]
struct Cfgs {
    values: BTreeMap<String, Vec<String>>,
    bare: std::collections::BTreeSet<String>,
}

impl Cfgs {
    fn flag(&self, name: &str) -> bool {
        self.bare.contains(name)
    }

    fn equals(&self, key: &str, value: &str) -> bool {
        self.values
            .get(key)
            .is_some_and(|values| values.iter().any(|v| v == value))
    }
}

/// 迷你 cfg 表达式求值：`all(..)` / `any(..)` / `not(..)` / `key = "value"` / `flag`。
fn evaluate(expression: &str, cfgs: &Cfgs) -> anyhow::Result<bool> {
    let mut parser = Parser {
        text: expression,
        at: 0,
        cfgs,
    };
    let value = parser.expression()?;
    parser.skip_space();
    if parser.at != parser.text.len() {
        bail!("cfg 表达式有未消费的尾部：{:?}", &parser.text[parser.at..]);
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    cfgs: &'a Cfgs,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while self
            .text
            .as_bytes()
            .get(self.at)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.at += 1;
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        self.skip_space();
        if self.text[self.at..].starts_with(token) {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn identifier(&mut self) -> anyhow::Result<String> {
        self.skip_space();
        let start = self.at;
        while self
            .text
            .as_bytes()
            .get(self.at)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            self.at += 1;
        }
        if self.at == start {
            bail!("cfg 表达式在 {:?} 处缺少标识符", &self.text[start..]);
        }
        Ok(self.text[start..self.at].to_string())
    }

    fn arguments(&mut self) -> anyhow::Result<Vec<bool>> {
        self.skip_space();
        if !self.eat("(") {
            bail!("cfg 函数调用缺少 '('");
        }
        let mut values = Vec::new();
        loop {
            values.push(self.expression()?);
            if self.eat(",") {
                continue;
            }
            if self.eat(")") {
                return Ok(values);
            }
            bail!("cfg 函数调用的参数之间缺少 ',' 或 ')'");
        }
    }

    fn expression(&mut self) -> anyhow::Result<bool> {
        self.skip_space();
        // 函数形式：all/any/not。
        for (name, combine) in [("all", 0u8), ("any", 1), ("not", 2)] {
            if self.text[self.at..].starts_with(name)
                && self
                    .text
                    .as_bytes()
                    .get(self.at + name.len())
                    .is_some_and(|b| *b == b'(')
            {
                self.at += name.len();
                let values = self.arguments()?;
                return match combine {
                    0 => Ok(values.iter().all(|v| *v)),
                    1 => Ok(values.iter().any(|v| *v)),
                    _ => {
                        if values.len() != 1 {
                            bail!("cfg not(..) 需要一个参数");
                        }
                        Ok(!values[0])
                    }
                };
            }
        }
        // 谓词：`key = "value"` 或裸 flag。
        let key = self.identifier()?;
        self.skip_space();
        if self.eat("=") {
            self.skip_space();
            if !self.eat("\"") {
                bail!("cfg 谓词值缺少引号");
            }
            let start = self.at;
            while self
                .text
                .as_bytes()
                .get(self.at)
                .is_some_and(|b| *b != b'"')
            {
                self.at += 1;
            }
            if !self.eat("\"") {
                bail!("cfg 谓词值未闭合");
            }
            let value = &self.text[start..self.at - 1];
            if key == "feature" {
                // rustc cfg 里裸 flag 是 feature 名（如 `unix`、`sse2`）；`feature="x"`
                // 是新语法糖，按同义处理。
                Ok(self.cfgs.flag(value))
            } else {
                Ok(self.cfgs.equals(&key, value))
            }
        } else {
            Ok(self.cfgs.flag(&key))
        }
    }
}

#[cfg(test)]
mod tests;
