//! 执行档接收调用方交付的汇编适配器与执行通道。目录名只归属语料和报告，
//! 不能决定目标布局、机器实现或执行方式；具体 ABI 约束由测试夹具负责。
//!
//! `asm/exec/<isa>/<名>.s` 是源码；同名 `.expect` 给期望：`args = 40 2` / `ret = 42`。
//!
//! [`CompiledFunction`]: code_forge::backend::CompiledFunction

use std::path::Path;

use super::targets::AssemblyTarget;
use crate::exec::executor::Executor;
use forge_test_model::{CaseResult, MatrixReport, Outcome};

/// 一条汇编小程序。
#[derive(Debug, Clone)]
pub struct AsmProgram {
    /// 名字（文件名去扩展名）。
    pub name: String,
    /// 源码（逐字）。
    pub src: String,
    /// 实参（u64；按该机 ABI 进参数寄存器）。
    pub args: Vec<u64>,
    /// 期望返回值。
    pub ret: u64,
}

/// 读取调用方提供的语料目录；缺目录、目录项读取失败和空目录都不能算执行覆盖。
pub fn load_programs(dir: &Path) -> Result<Vec<AsmProgram>, String> {
    let mut out = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("读 {} 失败：{e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("枚举 {} 失败：{e}", dir.display()))?
        .into_iter()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("s"))
        .collect();
    entries.sort();
    for p in entries {
        let src =
            std::fs::read_to_string(&p).map_err(|e| format!("读 {} 失败：{e}", p.display()))?;
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let expect = p.with_extension("expect");
        let (args, ret) = parse_expect(&expect)?;
        out.push(AsmProgram {
            name,
            src,
            args,
            ret,
        });
    }
    if out.is_empty() {
        return Err(format!("{} 没有汇编小程序", dir.display()));
    }
    Ok(out)
}

/// 解析 `.expect`：`args = 40 2` / `ret = 42`。
///
/// `#` 开头的整行是注释（**整行**，不是行内——注释里写 `=` 不该被当成键值）。
fn parse_expect(path: &Path) -> Result<(Vec<u64>, u64), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读期望文件 {} 失败：{e}", path.display()))?;
    let mut args = Vec::new();
    let mut ret = 0u64;
    let mut saw_ret = false;
    let mut saw_args = false;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else {
            return Err(format!("{}: `{l}` 不是 `键 = 值`", path.display()));
        };
        match k.trim() {
            "args" => {
                if saw_args {
                    return Err(format!("{}: 重复 args", path.display()));
                }
                saw_args = true;
                args = v
                    .split_whitespace()
                    .map(|n| {
                        n.parse::<u64>()
                            .map_err(|e| format!("args `{n}` 解析失败：{e}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?
            }
            "ret" => {
                if saw_ret {
                    return Err(format!("{}: 重复 ret", path.display()));
                }
                ret = v
                    .trim()
                    .parse::<u64>()
                    .map_err(|e| format!("ret `{}` 解析失败：{e}", v.trim()))?;
                saw_ret = true;
            }
            other => return Err(format!("{}: 未知键 `{other}`", path.display())),
        }
    }
    if !saw_ret {
        return Err(format!("{}: 缺 `ret = …`", path.display()));
    }
    Ok((args, ret))
}

/// 执行能力与汇编能力独立；没有执行工具仍要检查汇编，不能退回本机。
pub enum Channel<'a> {
    Available(&'a dyn Executor),
    Unavailable(&'a str),
}

pub fn run_program(target: &dyn AssemblyTarget, channel: &Channel<'_>, p: &AsmProgram) -> Outcome {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_impl(target, channel, p)
    })) {
        Ok(outcome) => outcome,
        Err(payload) => Outcome::Failed {
            reason: payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).into()))
                .unwrap_or_else(|| "汇编或执行器 panic".into()),
        },
    }
}

fn run_impl(target: &dyn AssemblyTarget, channel: &Channel<'_>, p: &AsmProgram) -> Outcome {
    let compiled = match target.assemble(&p.src) {
        Ok(compiled) => compiled,
        Err(reason) => return Outcome::Failed { reason },
    };
    let executor = match channel {
        Channel::Available(executor) => executor,
        Channel::Unavailable(reason) => {
            return Outcome::Unavailable {
                reason: format!("已汇编，未执行：{reason}"),
            };
        }
    };
    // args/ret 的 u64 是测试通道位模式；范围由实际执行器声明，不代表客体布局。
    if !executor.integer_result_range().contains(&(p.ret as i64)) {
        return Outcome::Unsupported {
            reason: format!("{} 返回通道不能表示 {}", executor.name(), p.ret as i64),
        };
    }
    let got = match executor.exec_code(&compiled, &p.args) {
        Ok(got) => got,
        Err(reason) => return Outcome::Failed { reason },
    };
    if got != p.ret {
        return Outcome::Failed {
            reason: format!("期望 {}，得到 {got}", p.ret),
        };
    }
    Outcome::Executed
}

/// 名称仅归属报告，实际行为完全来自传入的适配器和通道实例。
pub fn run_suite(
    matrix: &str,
    target: &dyn AssemblyTarget,
    channel: &Channel<'_>,
    programs: &[AsmProgram],
) -> Result<MatrixReport, String> {
    // 在执行前校验身份，重复名称或空清单不能产生不可归属的执行副作用。
    let pending = programs
        .iter()
        .map(|p| CaseResult {
            name: p.name.clone(),
            outcome: Outcome::Unavailable {
                reason: "尚未执行".into(),
            },
        })
        .collect();
    MatrixReport::new(matrix, pending)?;
    MatrixReport::new(
        matrix,
        programs
            .iter()
            .map(|p| CaseResult {
                name: p.name.clone(),
                outcome: run_program(target, channel, p),
            })
            .collect(),
    )
}
