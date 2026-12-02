//! 目标内的签名校验使用请求规划器；实际宿主 C ABI 由 host 模块独立核对。
use super::binding::JitBindError;
use crate::pipeline::signature::{JitSig, JitSigShape, abi};
use forge_isa_runtime::machine::call_plan::{CallPlanner, CallRequest};

/// 长度契约的序号属于语言固定前缀，隐藏 sret 或拆分载体不能改变计数参数。
#[allow(clippy::result_large_err)]
pub(super) fn validate_termination(
    signature: &JitSig,
    termination: super::binding::VariadicTermination,
) -> Result<(), JitBindError> {
    use crate::pipeline::signature::JitType;
    if let super::binding::VariadicTermination::Counted { param } = termination {
        let source = &signature.source;
        let Some(ty) = source.params.get(param) else {
            return Err(JitBindError::ParamCount {
                expected: param.saturating_add(1),
                found: source.params.len(),
            });
        };
        if !matches!(ty, JitType::Int { .. } | JitType::Bool) {
            return Err(JitBindError::ParamType {
                kind: "变参计数",
                index: param,
                expected: JitType::Int {
                    bits: signature.target.pointer_bits(),
                },
                found: ty.clone(),
                hint: "Counted 的 param 必须是整数形参",
            });
        }
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
pub(super) fn request(
    source: &JitSigShape,
    layout: &forge_ir::DataLayout,
    conv: &str,
) -> Result<CallRequest, JitBindError> {
    let unsupported = |reason| JitBindError::UnsupportedAbi { reason };
    let view = |ty| abi::view(ty, layout).map_err(unsupported);
    let mut request = CallRequest::new(
        conv,
        view(&crate::pipeline::signature::JitType::Ptr { addr_space: 0 })?,
    )
    .args(
        source
            .params
            .iter()
            .map(view)
            .collect::<Result<Vec<_>, _>>()?,
    )
    .rets(
        source
            .returns
            .iter()
            .map(view)
            .collect::<Result<Vec<_>, _>>()?,
    );
    if source.variadic {
        request = request.variadic(
            u32::try_from(source.params.len())
                .map_err(|_| unsupported("JIT 固定参数数目溢出".into()))?,
        );
    }
    Ok(request)
}

/// 普通绑定与变参固定前缀共用同一条校验路径，不能只比较类型而漏掉物理计划。
#[allow(clippy::result_large_err)]
pub(super) fn validate<'a>(
    source: &JitSigShape,
    artifact: &'a JitSig,
    planner: &dyn CallPlanner,
) -> Result<&'a JitSigShape, JitBindError> {
    let unsupported = |reason| JitBindError::UnsupportedAbi { reason };
    let request = request(
        source,
        artifact.target.data_layout(),
        &artifact.original_entry_plan.conv,
    )?;
    let plan = planner
        .plan_call(&request)
        .map_err(|e| unsupported(e.to_string()))?;
    let expected = abi::shape(source, &plan)
        .ok_or_else(|| unsupported("JIT 请求无法表示计划载体类型".into()))?;
    let actual = artifact
        .abi
        .as_ref()
        .ok_or_else(|| JitBindError::UnsupportedAbi {
            reason: "产物无法表示计划载体类型".into(),
        })?;
    super::binding::compare_shape(&expected, actual, "ABI")?;
    if !plan.same_call_contract(&artifact.original_entry_plan) {
        return Err(JitBindError::PlanMismatch);
    }
    Ok(actual)
}
