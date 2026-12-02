//! 测试入口先确认所需工具；没有工具时不构造“已编译”或“已执行”结果。
use forge_test_model::{Outcome, report_test};
use std::path::PathBuf;

pub(crate) fn with_tool(name: &str, tool: &str, path: Option<PathBuf>, execute: impl FnOnce()) {
    report_test(name, || {
        if path.is_some() {
            execute();
            Outcome::Executed
        } else {
            Outcome::Unavailable {
                reason: format!("执行工具 {tool} 未找到"),
            }
        }
    });
}
