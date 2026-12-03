//! 合法化 pass：**调用侧**聚合展开（sret 形参、call 结果拆段）。
//!
//! 从 `compiler.rs` 迁出（v23 M6 批次 2）——pass 体不再住在调用点旁边，
//! 由 `legalize::LegalizeDriver` 定序调用。
use crate::IrError;
use forge_ir::*;

/// 隐式结果物化增加的寄存器参数数目；栈地址通过普通 Store 交付。
fn sret_parameter_count(edges: &super::plan::AbiEdges, id: Inst) -> Result<usize, IrError> {
    if !matches!(
        edges.call_result_of(id),
        Some(forge_abi::RetLoc::Indirect { .. })
    ) {
        return Ok(0);
    }
    let location = edges
        .call_plans
        .get(id)
        .and_then(|plan| plan.hidden.sret.as_ref())
        .ok_or_else(|| IrError::Internal("间接调用结果缺少地址计划".into()))?;
    Ok(usize::from(location.as_reg().is_some()))
}

/// （`plan.ret = Indirect`，即 sret）时，给函数**前插**一个 `ptr` 形参，
/// 并把签名的返回清空——值写进缓冲由 [`expand_large_agg_ret`] 完成。
///
/// 在调用侧物化与返回写缓冲之前建立地址。形参展开可先登记聚合位置，
/// 本函数再插入隐藏参数；后续返回物化通过该地址写回，不依赖旧参数下标。
pub(crate) fn expand_sret_return(
    func: &mut Function,
    edges: &crate::pipeline::legalize::plan::AbiEdges,
) -> Result<Option<Value>, IrError> {
    // **只读计划**（v25 M1）：宽聚合返回是不是 sret，由计划相给出的 `RetLoc` 说
    //（`Indirect` = 调用方出缓冲）。本 pass 不再问引擎。
    if !matches!(edges.ret, Some(forge_abi::RetLoc::Indirect { .. })) {
        return Ok(None);
    }
    // 签名经本函数唯一的一次类型快照读取；便捷入口每次都会单独取锁。
    // 快照在进入任何签名改写之前释放（否则写侧会整表克隆）。
    let (result_ty, old_sig, big) = {
        let store = func.types.borrow();
        let signature = store.get_signature(func.signature);
        let result_ty = signature
            .returns
            .first()
            .copied()
            .ok_or_else(|| IrError::Internal("sret 计划缺少原始返回类型".into()))?;
        (
            result_ty,
            signature.clone(),
            store.data_layout.endianness == Endianness::Big,
        )
    };
    // IR 中排在第 0 个参数只是索引约定；物理位置由 sret 属性交给 ABI 引擎决定。
    // 引擎用 Reg(StructReturn) 传递缓冲地址，因此 AArch64 x8 不再占用用户参数 x0。
    let location = edges
        .entry_plan
        .as_ref()
        .and_then(|plan| plan.hidden.sret.as_ref())
        .ok_or_else(|| IrError::Internal("间接返回缺少原始地址计划".into()))?;
    let p = match location {
        forge_abi::PointerLoc::Reg(_) => func.prepend_param(
            TypeId::PTR,
            "<sret>",
            ParamAttributes {
                sret: Some(result_ty),
                ..Default::default()
            },
        ),
        forge_abi::PointerLoc::Stack { .. } => {
            let entry = func.entry();
            let tail = func.dfg.block(entry).inst_order.len();
            let address = super::agg_param::incoming_operand(
                func,
                entry,
                edges,
                &location.as_placement(),
                big,
            )?;
            let value =
                super::agg_param::load_value(func, entry, address, TypeId::PTR, Opcode::Load);
            let order = &mut func.dfg.block_mut(entry).inst_order;
            let generated = order.split_off(tail);
            order.splice(0..0, generated);
            value
        }
    };
    // 清空的是语言层结果；物理 ABI 若要求回送缓冲地址，原始计划中的
    // hidden.sret_echo 保留义务，返回 lowering 读取保存的 sret 值完成回送。
    // 签名快照取自 prepend 之前，因此 Reg 落点要显式补回隐藏指针参数
    //（`prepend_param` 已在 IR 层插入同一形参，避免二次取锁重读签名）。
    let mut params = old_sig.params.clone();
    if matches!(location, forge_abi::PointerLoc::Reg(_)) {
        params.insert(0, (TypeId::PTR, ImmStr::from("<sret>")));
    }
    let new_sig = FunctionSignature {
        params,
        returns: Vec::new(),
        calling_convention: old_sig.calling_convention,
        variadic: old_sig.variadic,
    };
    func.signature = func.types.borrow_mut().register_signature(new_sig);
    Ok(Some(p))
}

mod args;
mod extensions;
pub(crate) mod metadata;
mod results;

pub(crate) use args::expand_agg_call_args;
pub(crate) use extensions::expand as expand_integer_extensions;
pub(crate) use results::{expand_large_agg_call_results, expand_large_agg_ret};
