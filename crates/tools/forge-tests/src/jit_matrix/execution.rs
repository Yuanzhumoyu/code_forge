//! 执行选择与结果通道相互独立；此层不根据 ISA 名字决定可执行性。
use super::{Case, CaseKind, Outcome, Requirement};
use crate::exec::executor::Executor;
use code_forge::backend::{TargetFeatures, TargetMachine};

pub enum Execution {
    Native,
    External(Box<dyn Executor>),
    Unavailable(String),
}

impl Execution {
    pub(super) fn executor(&self) -> Option<&dyn Executor> {
        match self {
            Self::External(executor) => Some(executor.as_ref()),
            Self::Native => None,
            // 只允许编译用例越过 Unavailable；它不会调用执行原语。
            Self::Unavailable(reason) => panic!("执行前置检查遗漏：{reason}"),
        }
    }

    pub(super) fn check(&self, machine: impl TargetMachine, case: &Case) -> Result<(), Outcome> {
        let kind = &case.kind;
        if matches!(kind, CaseKind::CompileOnly(_)) {
            return Ok(());
        }
        if let Self::Unavailable(reason) = self {
            return Err(Outcome::Unavailable {
                reason: reason.clone(),
            });
        }
        for requirement in case.requirements {
            match requirement {
                Requirement::HostAddressSpace if !matches!(self, Self::Native) => {
                    return Err(Outcome::Unsupported {
                        reason: "用例含本进程回调地址，需要宿主地址空间".into(),
                    });
                }
                Requirement::Feature(name) => {
                    let features = TargetFeatures::from_names([*name]).expect("valid case feature");
                    let available = match self {
                        Self::Native => machine
                            .host_abi()
                            .is_some_and(|host| host.supports_features(&features)),
                        Self::External(executor) => executor.supports_feature(name),
                        Self::Unavailable(_) => unreachable!(),
                    };
                    if !available {
                        return Err(Outcome::Unsupported {
                            reason: format!("执行环境未提供所需扩展：{name}"),
                        });
                    }
                }
                Requirement::HostAddressSpace => {}
            }
        }
        let executor = match self {
            Self::Native => return Ok(()),
            Self::Unavailable(reason) => {
                return Err(Outcome::Unavailable {
                    reason: reason.clone(),
                });
            }
            Self::External(executor) => executor,
        };
        let expected = match kind {
            CaseKind::I32(_, e) | CaseKind::Block(_, e) => i64::from(*e),
            CaseKind::I64(_, e) | CaseKind::Module(_, e) => *e,
            CaseKind::Bool(_, e) => i64::from(*e),
            CaseKind::Args { expected, .. } | CaseKind::F64Args { expected, .. } => *expected,
            CaseKind::F64(_, _) => {
                if executor.supports_f64_result() {
                    return Ok(());
                }
                return Err(Outcome::Unsupported {
                    reason: format!("{} 未提供浮点返回通道", executor.name()),
                });
            }
            CaseKind::CompileOnly(_) => unreachable!(),
        };
        let range = executor.integer_result_range();
        if !range.contains(&expected) {
            return Err(Outcome::Unsupported {
                reason: format!(
                    "{} 返回通道 {:?} 不能表示期望值 {expected}",
                    executor.name(),
                    range
                ),
            });
        }
        Ok(())
    }
}
