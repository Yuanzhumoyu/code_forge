//! 宿主 C 调用边界。目标请求可以自定义规则，不能同时充当校验它的参照。
//! 参照由所选 TargetMachine 实例提供；本层不按 ISA／OS 名称选择实现，
//! 也不维护第二份后端目录。新增后端沿已有机器接入路径提供能力即可。
use super::binding::JitBindError;
use crate::pipeline::signature::{JitSig, JitSigShape};
pub use forge_isa_runtime::machine::host::HostAbi;

pub(super) fn supports(reference: &HostAbi, artifact: &JitSig) -> bool {
    reference.supports(&artifact.target) && reference.supports_features(artifact.target.features())
}

/// 已知异构目标仍可检查目标内签名，但不可通过 JitFn::call 执行。对本架构产物，
/// 必须另算宿主计划；目标的 C 别名、同名覆盖规则和钩子均不能改写此参照。
#[allow(clippy::result_large_err)]
pub(super) fn validate(
    source: &JitSigShape,
    artifact: &JitSig,
    reference: Option<&HostAbi>,
) -> Result<bool, JitBindError> {
    // 未提供参照或不匹配的目标仍可检查其签名；产物本身不能授予本机调用能力。
    let Some(reference) = reference.filter(|r| supports(r, artifact)) else {
        return Ok(false);
    };
    let conv = reference.convention();
    let request = super::abi::request(source, reference.layout(), conv)?;
    let target_request = super::abi::request(source, artifact.target.data_layout(), conv)?;
    // 寄存器参数的计划可能不保留源对象对齐；因此布局必须单独比较，不能只靠
    // 物理计划间接验证。TyView 包含聚合字段偏移，不能仅比较总大小或指针位宽。
    for (kind, host, target) in [
        ("参数", &request.args, &target_request.args),
        ("返回值", &request.rets, &target_request.rets),
    ] {
        for (index, (host, target)) in host.iter().zip(target).enumerate() {
            if host != target {
                return Err(JitBindError::HostLayoutMismatch { kind, index });
            }
        }
    }
    let plan =
        reference
            .planner()
            .plan_call(&request)
            .map_err(|error| JitBindError::UnsupportedAbi {
                reason: error.to_string(),
            })?;
    if plan.conv == artifact.original_entry_plan.conv
        && plan.revision != artifact.original_entry_plan.revision
    {
        return Err(JitBindError::HostAbiRevisionMismatch {
            expected: plan.revision.map(|revision| revision.to_string()),
            found: artifact
                .original_entry_plan
                .revision
                .as_ref()
                .map(ToString::to_string),
        });
    }
    if !plan.same_call_contract(&artifact.original_entry_plan) {
        return Err(JitBindError::HostAbiMismatch {
            expected: conv.into(),
            found: artifact.original_entry_plan.conv.clone(),
        });
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
