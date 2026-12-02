//! 独立工具参照只记录编译；工具缺失与工具故障分开，断言完成才交付证据。
use forge_test_model::{Outcome, report_test};
use std::path::Path;
use std::process::{Command, Output};

pub(crate) fn with_tools(name: &str, tools: &[&str], check: impl FnOnce()) {
    report_test(name, || {
        for tool in tools {
            match Command::new(tool).arg("--version").output() {
                Ok(output) if output.status.success() => {}
                Ok(output) => {
                    return Outcome::Failed {
                        reason: format!(
                            "参照工具 {tool} 版本探测失败：{}：{}",
                            output.status,
                            String::from_utf8_lossy(&output.stderr)
                        ),
                    };
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Outcome::Unavailable {
                        reason: format!("参照工具 {tool} 未找到"),
                    };
                }
                Err(error) => {
                    return Outcome::Failed {
                        reason: format!("启动参照工具 {tool} 失败：{error}"),
                    };
                }
            }
        }
        check();
        Outcome::Compiled
    });
}

/// 已通过探测后，启动失败、非零退出和读取失败属于用例失败，不改写成工具缺失。
pub(crate) fn run(tool: &str, args: &[&str], cwd: &Path) -> Output {
    let output = Command::new(tool)
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| panic!("启动参照工具 {tool} {args:?} 失败：{error}"));
    assert!(
        output.status.success(),
        "参照工具 {tool} {args:?} 失败：{}：{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
