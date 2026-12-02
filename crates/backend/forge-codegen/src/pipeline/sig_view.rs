//! **IR 视图 → 引擎视图**（v20 A2b）：把 `FunctionSignature` 与 `Function` 上的
//! `ParamAttributes`/`ret_attrs` 投影成 `forge_abi::Signature`（类型摊成 [`TyView`]、
//! 属性折成 [`DeclAttrs`]）。
//!
//! ## 为什么需要这一层
//!
//! 声明属性必须同时影响入口与调用规划；只在发射时解释会让两端使用不同落点。
//! `byval(T)` 按对象 T 投影类型，其余属性映射为引擎输入：
//!
//! ```text
//! Function.param_attrs[i]  ──┐
//! FunctionSignature.params ──┼─► signature_view() ─► forge_abi::Signature
//! TypeStore（大小/对齐）    ──┘                          │
//!                                                       ▼
//!                              plan_fn(target, rules, binding, sig) → AbiPlan
//! ```
//!
//! 两条纪律：
//!
//! 1. **类型只摊开、不猜测**：投影**只有一份**——`TyView::from_ir_type`
//!    （`forge-abi-model`；调用点/被调方/本模块共用），大小/对齐一律取 `TypeStore` 的权威值
//!    （按成员求和会漏掉填充）；摊不开的类型（可扩展向量等）落到 `TyKind::Other`，
//!    由规则兜底，不假装它是标量。
//! 2. **属性只映射、不发明**：`byval(TypeId)` 的字节数由那个类型算；`align = 0` = 未声明。

use forge_abi::{DeclAttrs, Signature, TyView};
use forge_ir::error::IrError;
use forge_ir::ir::function::{Function, ParamAttributes};
use forge_ir::ir::types::TypeStore;

/// `byval(T)` 在参数形状中按 T 分类；IR 仍持有地址。不能再次通过引擎
/// 的 byval 标记强制改成间接传递；标记只要求计划完整描述对象的物化载体。
pub fn decl_attrs(a: &ParamAttributes, store: &TypeStore) -> DeclAttrs {
    DeclAttrs {
        byval: a.byval.is_some(),
        sret: a.sret.is_some(),
        inreg: a.inreg,
        consecutive: a.consecutive,
        zeroext: a.zeroext,
        signext: a.signext,
        align: (a.align > 0)
            .then_some(a.align)
            .or_else(|| a.byval.map(|t| store.alignment(t))),
    }
}

/// `Function` 的 ABI 视图：签名 + 声明属性（`param_attrs` 是按参数索引的）。
///
/// 返回的错误只有一种情形：函数引用的签名句柄不在类型表里（IR 被改坏）。
pub fn signature_view(func: &Function) -> Result<Signature, IrError> {
    let store = func.types.borrow();
    signature_view_with_store(func, &store)
}

/// 已持有类型快照的计划相复用同一投影，避免嵌套获取类型锁。
pub(crate) fn signature_view_with_store(
    func: &Function,
    store: &TypeStore,
) -> Result<Signature, IrError> {
    let sig = store
        .signature_opt(func.signature)
        .ok_or_else(|| IrError::Internal("函数引用的签名不在类型表里（IR 结构损坏）".into()))?;
    if func.param_attrs.len() > sig.params.len() || func.ret_attrs.len() > sig.returns.len() {
        return Err(IrError::Semantic(
            "signature has excess ABI attributes".into(),
        ));
    }
    // 引擎的返回属性目前对应首个结果，额外结果的非默认 ABI 属性必须明确拒绝。
    for (&ty, attrs) in sig.returns.iter().zip(&func.ret_attrs).skip(1) {
        if !crate::pipeline::signature::same_value((store, ty, Some(attrs)), (store, ty, None))? {
            return Err(IrError::capability(
                "ABI_ADDITIONAL_RETURN_ATTRS",
                "ABI attributes on additional returns",
            ));
        }
    }

    let params: Vec<(String, TyView)> = sig
        .params
        .iter()
        .enumerate()
        .map(|(i, (ty, name))| {
            let ty = func.param_attrs.get(i).and_then(|a| a.byval).unwrap_or(*ty);
            (name.to_string(), TyView::from_ir_type(store, ty))
        })
        .collect();
    // 声明属性按参数索引对齐（`param_attrs` 可以比参数少）。
    let attrs: Vec<DeclAttrs> = (0..params.len())
        .map(|i| {
            func.param_attrs
                .get(i)
                .map(|a| decl_attrs(a, store))
                .unwrap_or_default()
        })
        .collect();
    let ret_attrs = func
        .ret_attrs
        .first()
        .map(|a| decl_attrs(a, store))
        .unwrap_or_default();

    Ok(Signature {
        params,
        attrs,
        // **全部**返回类型（v20 A6 的多值返回）：IR 的 `returns: Vec<TypeId>` 就是
        // 多值返回的来源（ScalarPair 拆出来的两个标量、`(i64,i64,i64)` 这类），
        // 只取 `first()` 会把"第二个值在哪个寄存器"留给发射侧硬编码（旧实现就是
        // 写死 x86 的类内号 1 = RDX，换台机器就错）。
        rets: sig
            .returns
            .iter()
            .map(|t| TyView::from_ir_type(store, *t))
            .collect::<Vec<_>>(),
        ret_attrs,
        variadic: sig.variadic,
        fixed_count: sig.params.len(),
    })
}

/// 调用边界的原始签名。按操作数位置保留属性，间接调用的目标地址不占参数槽。
/// 变参固定前缀优先取 CallSite 的显式函数类型，直接调用也可查询模块表；
/// 省略函数类型的间接调用为非变参。不能凭实参形状猜测未命名参数起点。
pub(crate) fn call_signature_view(
    func: &Function,
    store: &TypeStore,
    inst: forge_ir::Inst,
    module_sigs: Option<&forge_ir::ModuleSigs>,
) -> Result<Signature, IrError> {
    let data = func.dfg.inst_data(inst);
    let skip = usize::from(data.opcode == forge_ir::Opcode::CallIndirect);
    let shape = |value| {
        func.dfg
            .value_type(value)
            .map(|ty| TyView::from_ir_type(store, ty))
            .ok_or_else(|| IrError::Internal(format!("调用 {inst:?} 的值 {value:?} 缺少类型")))
    };
    let params = data
        .operands
        .iter()
        .skip(skip)
        .enumerate()
        .map(|(index, &value)| {
            let ty = match data.param_attrs.get(index).and_then(|a| a.byval) {
                Some(ty) => TyView::from_ir_type(store, ty),
                None => shape(value)?,
            };
            Ok::<_, IrError>((format!("arg{index}"), ty))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let rets = data
        .results
        .iter()
        .map(|&value| shape(value))
        .collect::<Result<Vec<_>, _>>()?;
    let attrs = data
        .param_attrs
        .iter()
        .map(|a| decl_attrs(a, store))
        .collect();
    let call = data
        .call
        .as_ref()
        .ok_or_else(|| IrError::Semantic("call lacks CallSite".into()))?;
    let ret_attrs = call
        .ret_attrs
        .first()
        .map(|a| decl_attrs(a, store))
        .unwrap_or_default();
    let mut signature = Signature::with_rets(params, rets)
        .with_attrs(attrs)
        .with_ret_attrs(ret_attrs);
    if let Some(explicit) = &call.signature {
        if explicit.variadic {
            signature = signature.variadic(explicit.params.len());
        }
        return Ok(signature);
    }
    if data.opcode == forge_ir::Opcode::Call
        && let Some(entry) = data.immediates.iter().find_map(|im| match im {
            forge_ir::Immediate::Func(reference) => {
                module_sigs.and_then(|s| s.get(reference.index() as usize))
            }
            _ => None,
        })
        && entry.signature.variadic
    {
        signature = signature.variadic(entry.signature.params.len());
    }
    Ok(signature)
}
