//! 每轮函数/模块 pass 共用的校验和诊断出口；显式策略不受 debug_assertions 门控。
use crate::{OptimizerOptions, PassVerify};
use forge_ir::{Function, IrError, Verifier};

pub(crate) fn after_pass(
    function: &Function,
    pass: &str,
    options: &OptimizerOptions,
) -> Result<(), IrError> {
    if options.dump_each() {
        eprintln!(
            "[forge-opt] === IR after pass '{pass}' ===\n{}",
            forge_ir::text::TextExt::to_text(function, &forge_ir_forge_text::ForgePrint)
                .expect("print")
        );
    }
    let policy = options.verify().resolved();
    if policy == PassVerify::Off {
        return Ok(());
    }
    let mut verifier = Verifier::with_ctx(function.types.clone());
    if let Err(errors) = verifier.verify(function) {
        let detail = errors
            .iter()
            .map(|error| format!("{error:?}"))
            .collect::<Vec<_>>()
            .join("; ");
        let hard: Vec<_> = errors.iter().filter(|error| error.is_error()).collect();
        if policy == PassVerify::Error && !hard.is_empty() {
            if options.dump_on_error() {
                eprintln!(
                    "[forge-opt] === IR after pass '{pass}'（校验失败）===\n{}",
                    forge_ir::text::TextExt::to_text(function, &forge_ir_forge_text::ForgePrint)
                        .expect("print")
                );
            }
            let detail = hard
                .iter()
                .map(|error| format!("{error:?}"))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(IrError::Internal(format!(
                "pass '{pass}' 之后 '{}' 未通过 IR 校验：{detail}",
                function.name
            )));
        }
        log::warn!(
            "IR 校验诊断 after '{pass}' on '{}': {detail}",
            function.name
        );
    }
    Ok(())
}
