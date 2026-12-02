//! 提取并检查取参现场；具体游标布局和取值策略仍由 ABI 计划提供。
use forge_ir::*;

/// 一条 `va_arg` 的现场：`va_list` 指针操作数 + 结果类型判据。
pub(super) struct VaArgSite {
    pub(super) ap: Value,
    pub(super) ty: TypeId,
    pub(super) is_fp: bool,
    pub(super) is_f32: bool,
    /// 结果类型是否为**聚合**（走 `arg_rules.aggregate` 那条路；没声明那条规则 ⇒ fail-closed）。
    pub(super) is_agg: bool,
}

/// `va_arg` 的现场与**按结果类型的判据**（四份约定共用，缺一不可）：
///
/// - 向量 ⇒ `Unsupported`：要"mem → 向量寄存器"的取值能力（尚未申报），不能拿 GPR 取值糊过去；
/// - 标量浮点 ⇒ 只支持 `f64` 与 `f32`：`f32` 走 C/LLVM 的**默认实参提升**（调用方传 `f64`，
///   读取方取 `f64` 再窄回），更窄的浮点还没有能力声明。
pub(super) fn va_arg_site(func: &Function, ii: Inst) -> Result<VaArgSite, IrError> {
    let (ap, res) = {
        let inst = func.dfg.inst_data(ii);
        let ap = *inst
            .operands
            .first()
            .ok_or_else(|| IrError::Internal("va_arg：缺 va_list 指针操作数".into()))?;
        let res = *inst
            .results
            .first()
            .ok_or_else(|| IrError::Internal("va_arg：缺结果值".into()))?;
        (ap, res)
    };
    let ty = func
        .dfg
        .value_type(res)
        .ok_or_else(|| IrError::Internal("va_arg：结果值没有类型".into()))?;
    let (is_fp, is_f32, bits, is_vec, is_agg) = {
        let ts = func.types.borrow();
        (
            ts.is_float(ty),
            ts.is_float(ty) && ts.size_bytes(ty) == 4,
            ts.size_bytes(ty) * 8,
            ts.is_vector(ty) || ts.is_scalable_vector(ty),
            ts.is_aggregate(ty),
        )
    };
    // 聚合不再无条件拒绝：`expand_arg` 会去查 `arg_rules.aggregate`，**没声明**那条规则才
    // fail-closed（v23 收尾：数据面已支持，win64 已声明"间接"形态）。
    if is_vec {
        return Err(IrError::capability(
            "VA_ARG_VECTOR_MEM",
            "va_arg: 向量结果需要「mem → 向量寄存器」的取值能力（尚未申报）",
        ));
    }
    if is_fp && bits != 32 && bits != 64 {
        return Err(crate::IrError::capability(
            "VA_ARG_FLOAT_WIDTH",
            "va_arg: 只支持 f64 与 f32（f32 走默认提升的窄回）；更窄的浮点还没有能力声明",
        ));
    }
    Ok(VaArgSite {
        ap,
        ty,
        is_fp,
        is_f32,
        is_agg,
    })
}
