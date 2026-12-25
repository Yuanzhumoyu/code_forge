//! 门禁清单由仓库 verification/gates.json 提供；本地与 CI 执行同一命令及验收条件。
//! 测试是否执行取自 libtest 事件，不把子进程成功退出或缺工具当作验证成功。
use std::path::PathBuf;

use anyhow::Context;
use clap::Args as ClapArgs;
mod events;
pub(crate) mod hostabi;
mod model;
mod runner;
use model::{Plan, Report};

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// 选择清单声明的子集；省略则选择 all
    #[arg(long, value_name = "SUBSET")]
    pub subset: Option<String>,
    /// 只执行清单中的 guards 子集
    #[arg(long, conflicts_with = "subset")]
    pub guards: bool,
    /// 显式排除文档检查，报告中保留 skipped 状态
    #[arg(long)]
    pub no_docs: bool,
    /// 向 stdout 输出完整 JSON 报告，子进程输出写入 stderr
    #[arg(long)]
    pub json: bool,
    /// 只列出步骤；同时使用 --json 得到机器可读清单
    #[arg(long)]
    pub list: bool,
    /// 按清单中的步骤身份选择，可重复；未知身份直接报错
    #[arg(long = "step", conflicts_with_all = ["subset", "guards"])]
    pub steps: Vec<String>,
    /// 门禁配置路径；默认使用仓库 verification/gates.json
    #[arg(long)]
    pub manifest: Option<PathBuf>,
    /// 另存 JSON 报告；日志默认写到仓库 target/gate
    #[arg(long)]
    pub report: Option<PathBuf>,
}

pub fn run(args: &Args, _verbose: bool) -> anyhow::Result<i32> {
    let root = crate::env::detect_repo().context("找不到 code-forge 仓库根目录")?;
    let path = args
        .manifest
        .clone()
        .unwrap_or_else(|| root.join("verification/gates.json"));
    let plan = Plan::read(&path)?;
    let subset = if args.guards {
        "guards"
    } else {
        args.subset.as_deref().unwrap_or("all")
    };
    let steps = plan.select(subset, &args.steps)?;
    if args.list {
        if args.json {
            println!("{}", serde_json::to_string_pretty(&steps)?);
        } else {
            for step in steps {
                println!("{}: {} ({:?})", step.id, step.description, step.command);
            }
        }
        return Ok(0);
    }
    // 每次运行独占目录；并发门禁或失败后的重试不能覆盖另一份证据。
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let logs = root
        .join("target/gate")
        .join(format!("{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&logs).context("创建门禁日志目录")?;
    let mut report = Report::default();
    for step in steps {
        eprintln!("[gate] {}: {}", step.id, step.description);
        let result = runner::execute(step, &root, &logs, args.no_docs);
        eprintln!(
            "[gate] {}: {:?} — {}",
            step.id, result.status, result.reason
        );
        report.steps.push(result);
    }
    report.finish();
    let encoded = serde_json::to_string_pretty(&report)?;
    std::fs::write(logs.join("report.json"), &encoded).context("保存本次门禁报告")?;
    if let Some(path) = &args.report {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &encoded)
            .with_context(|| format!("写入门禁报告 {}", path.display()))?;
    }
    if args.json {
        println!("{encoded}");
    } else {
        println!(
            "门禁：passed={} failed={} skipped={} unsupported={}，必需步骤全部通过={}",
            report.passed, report.failed, report.skipped, report.unsupported, report.ok
        );
        println!("报告：{}", logs.join("report.json").display());
    }
    Ok(i32::from(!report.ok))
}
