//! 子进程两个管道并发排空，逐行落盘；失败留在报告中，后续独立步骤仍会执行。
use super::{
    events::Events,
    model::{Kind, Result, Status, Step},
};
use anyhow::{Context, bail};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Instant;

pub(super) fn execute(step: &Step, root: &Path, logs: &Path, no_docs: bool) -> Result {
    let start = Instant::now();
    let path = logs.join(format!("{}.log", step.id));
    let mut result = Result {
        step: step.id.clone(),
        status: Status::Failed,
        reason: String::new(),
        exit_code: None,
        seconds: 0.0,
        tests: Default::default(),
        log: path.to_string_lossy().into_owned(),
        omissions: Vec::new(),
        matrices: Vec::new(),
    };
    // 在平台判断和文档枚举之前建立日志；前置失败也必须属于本次运行。
    let mut file = match File::create(&path) {
        Ok(file) => file,
        Err(error) => {
            result.reason = format!("创建步骤日志失败：{error}");
            result.seconds = start.elapsed().as_secs_f64();
            return result;
        }
    };
    if !step.supports(std::env::consts::OS, std::env::consts::ARCH) {
        result.status = Status::Unsupported;
        result.reason = format!(
            "清单未声明当前执行平台 {}/{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    } else if no_docs && step.kind == Kind::Docs {
        result.status = Status::Skipped;
        result.reason = "调用方显式选择 --no-docs".into();
    } else {
        let mut events = Events::default();
        match run(step, root, &mut file, &mut events, &mut result.exit_code) {
            Ok(()) => {
                let code = result.exit_code;
                if code != Some(0) {
                    result.reason = format!("子进程失败，退出码 {code:?}");
                } else if step.kind == Kind::Test {
                    // 原生执行矩阵只有在 manifest 为当前宿主申报了宿主 ABI 时才可能
                    // 产生（同一份 when 条件也生成 TargetMachine::host_abi）。未申报
                    // 的平台不把“必须 Executed”当作义务；Checked 矩阵仍全量必需。
                    let natives_relaxed = if step.matrices.is_empty() {
                        false
                    } else {
                        match super::hostabi::declared(root) {
                            Ok(declared) => !declared,
                            Err(error) => {
                                result.reason = format!("宿主 ABI 申报探测失败：{error:#}");
                                result.tests = events.counts;
                                result.omissions = events.omissions;
                                result.matrices = events.matrices;
                                return result;
                            }
                        }
                    };
                    match events
                        .finish(step.min_tests)
                        .and_then(|()| {
                            if natives_relaxed {
                                Ok(())
                            } else {
                                events.require_matrices(&step.matrices)
                            }
                        })
                        .and_then(|()| events.require_compiled_matrices(&step.compiled_matrices))
                        .and_then(|()| events.require_checked_matrices(&step.checked_matrices))
                    {
                        Err(error) => result.reason = error.to_string(),
                        Ok(()) if !events.omissions.is_empty() => {
                            result.status = Status::Skipped;
                            result.reason = "测试存在忽略或缺测，详见 omissions".into();
                        }
                        Ok(()) => {
                            result.status = Status::Passed;
                            result.reason = if natives_relaxed {
                                "测试执行记录与汇总一致；本平台未申报宿主 ABI，\
                                 原生矩阵按不可得处理（Checked 矩阵仍全量必需）"
                                    .into()
                            } else {
                                "测试执行记录与汇总一致".into()
                            };
                        }
                    }
                } else {
                    result.status = Status::Passed;
                    result.reason = "命令成功完成".into();
                }
            }
            Err(error) => result.reason = format!("{error:#}"),
        }
        result.tests = events.counts;
        result.omissions = events.omissions;
        result.matrices = events.matrices;
    }
    if let Err(error) = writeln!(file, "status: {:?}: {}", result.status, result.reason) {
        result.status = Status::Failed;
        result.reason = format!("{}；保存步骤结果失败：{error}", result.reason);
    }
    result.seconds = start.elapsed().as_secs_f64();
    result
}

fn run(
    step: &Step,
    root: &Path,
    file: &mut File,
    events: &mut Events,
    exit_code: &mut Option<i32>,
) -> anyhow::Result<()> {
    let mut args = step.command[1..].to_vec();
    if step.kind == Kind::Test {
        if !args.iter().any(|a| a == "--") {
            args.push("--".into());
        }
        args.extend(["-Z", "unstable-options", "--format=json", "--show-output"].map(String::from));
    }
    if step.kind == Kind::Docs {
        args.extend(documents(root)?);
    }
    let program = if cfg!(windows) && step.command[0] == "npx" {
        "npx.cmd"
    } else {
        &step.command[0]
    };
    // Cargo 启动的工具应复用该 Cargo 的绝对路径；重新经 PATH/rustup 查找
    // 可能切换到另一工具链，尤其是 rustc_private 的嵌套测试。
    let resolved = if program == "cargo" {
        std::env::var_os("CARGO")
    } else {
        None
    };
    let mut command = Command::new(
        resolved
            .as_deref()
            .unwrap_or_else(|| std::ffi::OsStr::new(program)),
    );
    // 构建身份由工作区 profile 和调用者的显式配置决定，门禁沿用同一份缓存。
    // 在这里改写调试级别或增量设置会额外生成一套依赖，也使 dev-full 无法兑现。
    command
        .args(&args)
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if step.kind == Kind::Docs && std::env::var_os("npm_config_cache").is_none() {
        command.env("npm_config_cache", root.join("target/tmp/npm-cache"));
    }
    writeln!(file, "command: {:?} {:?}", command.get_program(), args)?;
    let mut child = command
        .spawn()
        .with_context(|| format!("无法启动 {}", step.command[0]))?;
    let stdout = child.stdout.take().context("子进程缺少 stdout")?;
    let stderr = child.stderr.take().context("子进程缺少 stderr")?;
    let (send, receive) = mpsc::sync_channel(128);
    let output = spawn_reader(stdout, send.clone(), true);
    let errors = spawn_reader(stderr, send, false);
    let mut failure = None;
    for (stdout, line) in receive {
        match line {
            Ok(line) => {
                eprintln!("{line}");
                if let Err(error) = writeln!(file, "{line}") {
                    failure.get_or_insert_with(|| error.to_string());
                }
                if stdout
                    && step.kind == Kind::Test
                    && let Err(error) = events.line(&line)
                {
                    failure.get_or_insert_with(|| error.to_string());
                }
            }
            Err(error) => {
                failure.get_or_insert_with(|| format!("读取子进程输出失败：{error}"));
            }
        }
    }
    // 即使日志/解析失败也完成排空并回收当前子进程，不留下后台测试。
    let status = child.wait().context("等待门禁子进程")?;
    // 格式校验失败与进程退出是不同事实，报告必须同时保留。
    *exit_code = status.code();
    if output.join().is_err() || errors.join().is_err() {
        bail!("输出读取线程异常");
    }
    if let Some(error) = failure {
        bail!("{error}");
    }
    Ok(())
}
type Output = (bool, std::io::Result<String>);
fn spawn_reader(
    reader: impl Read + Send + 'static,
    sender: mpsc::SyncSender<Output>,
    stdout: bool,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            if sender.send((stdout, line)).is_err() {
                break;
            }
        }
    })
}

fn documents(root: &Path) -> anyhow::Result<Vec<String>> {
    // -z 保留空格、非 ASCII 路径；纳入未跟踪文件，新增文档也必须受检查。
    let result = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "*.md",
        ])
        .current_dir(root)
        .output()
        .context("取得文档清单")?;
    if !result.status.success() {
        bail!(
            "Git 文档清单失败（{}）：{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let mut paths = Vec::new();
    for bytes in result.stdout.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        let path = std::str::from_utf8(bytes).context("文档路径不是 UTF-8")?;
        if !path.starts_with("docs/archive/") && root.join(path).is_file() {
            paths.push(path.to_owned());
        }
    }
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        bail!("没有可检查的文档");
    }
    Ok(paths)
}
