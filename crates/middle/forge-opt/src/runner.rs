//! 函数和模块 pass 共用迭代语义；每次回调负责失效缓存及校验本轮结果。
use crate::{MAX_FIXED_POINT_ROUNDS, PassResult, PassRunMode, accumulate};
use forge_ir::IrError;

pub(crate) fn run_iterations(
    name: &str,
    mode: &PassRunMode,
    mut run: impl FnMut() -> Result<PassResult, IrError>,
) -> Result<PassResult, IrError> {
    let rounds = match mode {
        PassRunMode::Once => 1,
        PassRunMode::Iterate(n) => *n,
        PassRunMode::UntilFixedPoint => MAX_FIXED_POINT_ROUNDS,
    };
    let mut total = PassResult::default();
    for _ in 0..rounds {
        let result = run()?;
        accumulate(&mut total, &result);
        if matches!(mode, PassRunMode::UntilFixedPoint) && !result.changed {
            return Ok(total);
        }
    }
    if matches!(mode, PassRunMode::UntilFixedPoint) {
        return Err(IrError::Internal(format!(
            "pass '{name}' 在 {rounds} 轮未达不动点（上限 {MAX_FIXED_POINT_ROUNDS}）；检查 changed 判定"
        )));
    }
    Ok(total)
}
