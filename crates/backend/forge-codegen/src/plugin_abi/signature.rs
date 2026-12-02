//! 签名的独立帧携带精确源契约与两份实际计划；解码没有机器或规划器参数。
use super::codec::{Reader, Writer};
use crate::pipeline::signature::{FunctionContract, JitSig, JitSigShape, JitType};
use forge_abi::AbiPlan;
use forge_abi_model::plan::PlanCodecLimits;
use forge_ir::{CallConvId, ConvName};
use std::sync::Arc;
mod types;

const MAGIC: &[u8; 8] = b"FGSIG001";
fn plan_limits() -> PlanCodecLimits {
    PlanCodecLimits {
        max_frame_bytes: super::MAX_RESULT_BYTES,
        max_allocation_bytes: super::MAX_RESULT_BYTES,
    }
}

/// 自包含签名传输；开放名称与属性原样保留，不要求接收方注册同名后端。
/// 外层产物仍须核对机器码的目标；此帧不授予宿主执行能力。
pub fn encode_signature(sig: &JitSig) -> Result<Vec<u8>, String> {
    sig.validate().map_err(|error| error.to_string())?;
    let JitSig {
        contract,
        source,
        abi,
        original_entry_plan,
        entry_plan,
        conv,
        variadic,
        target,
    } = sig;
    let mut w = Writer::new(MAGIC);
    super::target::encode(&mut w, target)?;
    for plan in [original_entry_plan, entry_plan] {
        w.blob(&plan.encode_wire(plan_limits()).map_err(|e| e.to_string())?)?;
    }
    contract.encode_source(&mut w, target, original_entry_plan)?;
    types::encode_shape(&mut w, source)?;
    w.u32(u32::from(abi.is_some()));
    if let Some(shape) = abi {
        types::encode_shape(&mut w, shape)?;
    }
    match conv {
        CallConvId::Builtin(name) => {
            w.u32(0);
            w.text(name.as_str())?;
        }
        CallConvId::Named(name) => {
            w.u32(1);
            w.text(name)?;
        }
        CallConvId::Index(index) => {
            w.u32(2);
            w.u32(*index);
        }
    }
    w.u32(u32::from(*variadic));
    w.finish()
}

/// 所有字符串由接收方拥有，尤其是无法投影的类型原因；不泄漏 String 换取 static。
/// 类型深度及帧尺寸有界，未知变体／尾随数据直接报错。
pub fn decode_signature(bytes: &[u8]) -> Result<JitSig, String> {
    let mut r = Reader::new(bytes, MAGIC)?;
    let target = Arc::new(super::target::decode(&mut r)?);
    let original_entry_plan =
        AbiPlan::decode_wire(r.blob()?, plan_limits()).map_err(|e| e.to_string())?;
    let entry_plan = AbiPlan::decode_wire(r.blob()?, plan_limits()).map_err(|e| e.to_string())?;
    let contract =
        FunctionContract::decode_source(&mut r, target.clone(), original_entry_plan.clone())?;
    let source = types::decode_shape(&mut r)?;
    let abi = if r.boolean()? {
        Some(types::decode_shape(&mut r)?)
    } else {
        None
    };
    let conv = match r.u32()? {
        0 => CallConvId::Builtin(
            ConvName::from_str_exact(&r.text()?).ok_or("unknown builtin convention")?,
        ),
        1 => CallConvId::Named(r.text()?.into()),
        2 => CallConvId::Index(r.u32()?),
        _ => return Err("unknown convention tag".into()),
    };
    let variadic = r.boolean()?;
    r.finish()?;
    let sig = JitSig {
        contract,
        source,
        abi,
        original_entry_plan,
        entry_plan,
        conv,
        variadic,
        target,
    };
    sig.validate().map_err(|error| error.to_string())?;
    Ok(sig)
}
