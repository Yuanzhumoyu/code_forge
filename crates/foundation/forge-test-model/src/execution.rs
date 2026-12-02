//! 单项执行测试复用同一证据出口；用例自己说明执行条件，协议不识别工具或 ISA。
use crate::{CaseResult, MatrixReport, Outcome};

impl CaseResult {
    /// 只有用例交付的结果才成为证据；展开保留失败原因，不伪装成能力缺口。
    pub fn observe(name: impl Into<String>, check: impl FnOnce() -> Outcome) -> Self {
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)) {
            Ok(outcome) => outcome,
            Err(error) => Outcome::Failed {
                reason: error
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| {
                        error
                            .downcast_ref::<&str>()
                            .map(|message| (*message).into())
                    })
                    .filter(|message| !message.trim().is_empty())
                    .unwrap_or_else(|| "执行测试展开，载荷未提供字符串原因".into()),
            },
        };
        Self {
            name: name.into(),
            outcome,
        }
    }
}

/// 先交付以测试身份命名的单项矩阵，再让失败使 libtest 失败。
/// 缺工具或能力的外层测试可以结束，但必需执行门禁仍必须拒绝相应缺测。
pub fn report_test(name: &str, check: impl FnOnce() -> Outcome) {
    let case = CaseResult::observe(name, check);
    let report = MatrixReport::new(name, vec![case]).expect("valid test evidence");
    eprintln!("{}", report.event_line().expect("encode test evidence"));
    assert_eq!(report.counts().failed, 0, "{report:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observations_preserve_all_outcomes_and_panic_payloads() {
        for outcome in [
            Outcome::Executed,
            Outcome::Compiled,
            Outcome::Checked,
            Outcome::Unsupported {
                reason: "vendor extension absent".into(),
            },
            Outcome::Unavailable {
                reason: "vendor tool absent".into(),
            },
            Outcome::Failed {
                reason: "incorrect result".into(),
            },
        ] {
            let case = CaseResult::observe("vendor24", || outcome.clone());
            assert_eq!(case.name, "vendor24");
            assert_eq!(case.outcome, outcome);
        }
        for case in [
            CaseResult::observe("borrowed", || panic!("wrong high lane")),
            CaseResult::observe("owned", || {
                std::panic::panic_any(String::from("wrong high lane"))
            }),
        ] {
            assert_eq!(
                case.outcome,
                Outcome::Failed {
                    reason: "wrong high lane".into()
                }
            );
        }
        for case in [
            CaseResult::observe("opaque", || std::panic::panic_any(17u32)),
            CaseResult::observe("empty", || panic!("")),
            CaseResult::observe("whitespace", || {
                std::panic::panic_any(String::from(" \n\t"))
            }),
        ] {
            assert!(matches!(
                &case.outcome,
                Outcome::Failed { reason } if !reason.trim().is_empty()
            ));
            MatrixReport::new(case.name.clone(), vec![case])
                .unwrap()
                .event_line()
                .unwrap();
        }
    }
}
