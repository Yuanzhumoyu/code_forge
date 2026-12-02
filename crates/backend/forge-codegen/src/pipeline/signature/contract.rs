//! 链接契约保留 IR 的结构语义及目标布局，不复用面向 Rust 绑定的有损类型投影。
//! 类型编号、结构名、字段名和参数名均为模块局部信息，不能参与跨模块比较。
use crate::machine::target::TargetMachine;
use crate::pipeline::type_contract::TypeContract;
use crate::{CompileContext, TargetSpec};
use forge_abi::AbiPlan;
use forge_ir::ir::function::ParamAttributes;
use forge_ir::{Function, IrError, TypeId, TypeStore};
use std::sync::Arc;
mod wire;

/// 自包含函数链接契约。它证明声明与编译定义采用相同接口，不能证明裸地址的 ABI。
/// 字段保持私有，契约统一由编译管线构造；不对人工篡改的产物提供真实性证明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionContract {
    target: Arc<TargetSpec>,
    params: Vec<ValueContract>,
    returns: Vec<ValueContract>,
    variadic: bool,
    plan: AbiPlan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValueContract {
    ty: TypeContract,
    attrs: Attributes,
}

/// 这里只比较影响调用边界的属性；noalias/readonly 等优化承诺不是调用落点。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Attributes {
    byval: Option<TypeContract>,
    sret: Option<TypeContract>,
    zeroext: bool,
    signext: bool,
    inreg: bool,
    consecutive: bool,
    align: u32,
    // 未结构化的开放属性保守地按集合比较；不声称编译器已实现其 ABI 语义。
    extra: Vec<forge_ir::ImmStr>,
}

impl ValueContract {
    fn read(
        store: &TypeStore,
        ty: TypeId,
        attrs: Option<&ParamAttributes>,
    ) -> Result<Self, IrError> {
        let attrs = if let Some(a) = attrs {
            Attributes {
                byval: a
                    .byval
                    .map(|ty| TypeContract::read(store, ty, 0))
                    .transpose()?,
                sret: a
                    .sret
                    .map(|ty| TypeContract::read(store, ty, 0))
                    .transpose()?,
                zeroext: a.zeroext,
                signext: a.signext,
                inreg: a.inreg,
                consecutive: a.consecutive,
                align: if a.align == 0 {
                    a.byval
                        .map(|ty| store.layout(ty).map(|l| l.align))
                        .transpose()?
                        .unwrap_or(0)
                } else {
                    a.align
                },
                extra: {
                    let mut extra = a.extra.clone();
                    extra.sort();
                    extra.dedup();
                    extra
                },
            }
        } else {
            Attributes::default()
        };
        Ok(Self {
            ty: TypeContract::read(store, ty, 0)?,
            attrs,
        })
    }
}

/// 调用点与声明复用链接契约的精确类型／属性比较，不另建位宽近似规则。
pub(crate) fn same_value(
    a: (&TypeStore, TypeId, Option<&ParamAttributes>),
    b: (&TypeStore, TypeId, Option<&ParamAttributes>),
) -> Result<bool, IrError> {
    Ok(ValueContract::read(a.0, a.1, a.2)? == ValueContract::read(b.0, b.1, b.2)?)
}

impl FunctionContract {
    /// 从精确契约恢复声明，供编译生成的调用适配器使用。只有声明，没有伪造的实现。
    /// 约定来自产物原始计划；属性、对象布局和地址空间仍由后续链接比较核对。
    pub fn declaration(
        &self,
        name: &str,
        types: forge_ir::TypeContext,
    ) -> Result<Function, IrError> {
        let mut store = types.borrow_mut();
        let mut value = |v: &ValueContract| -> Result<_, IrError> {
            let ty = v.ty.materialize(&mut store)?;
            let a = &v.attrs;
            let attrs = ParamAttributes {
                byval: a
                    .byval
                    .as_ref()
                    .map(|t| t.materialize(&mut store))
                    .transpose()?,
                sret: a
                    .sret
                    .as_ref()
                    .map(|t| t.materialize(&mut store))
                    .transpose()?,
                zeroext: a.zeroext,
                signext: a.signext,
                inreg: a.inreg,
                consecutive: a.consecutive,
                align: a.align,
                extra: a.extra.clone(),
                ..Default::default()
            };
            Ok((ty, attrs))
        };
        let params = self
            .params
            .iter()
            .map(&mut value)
            .collect::<Result<Vec<_>, _>>()?;
        let returns = self
            .returns
            .iter()
            .map(value)
            .collect::<Result<Vec<_>, _>>()?;
        drop(store);
        let sig = forge_ir::FunctionSignature {
            params: params.iter().map(|(ty, _)| (*ty, "arg".into())).collect(),
            returns: returns.iter().map(|(ty, _)| *ty).collect(),
            calling_convention: forge_ir::CallConvId::named(&self.plan.conv),
            variadic: self.variadic,
        };
        let convention = sig.calling_convention.clone();
        let signature = types.borrow_mut().register_signature(sig);
        let mut function = Function::new(name, types, signature, convention);
        function.param_attrs = params.into_iter().map(|(_, attrs)| attrs).collect();
        function.ret_attrs = returns.into_iter().map(|(_, attrs)| attrs).collect();
        Ok(function)
    }

    /// 相同调用域只足够做链接比较；同一响应内的重复事实必须逐字段一致。
    pub(super) fn agrees_with(&self, target: &TargetSpec, plan: &AbiPlan) -> bool {
        self.target.as_ref() == target && self.plan == *plan
    }

    /// 声明没有函数体，直接使用请求的规划器；不构造空实现或借用宿主约定。
    pub fn for_declaration<M: TargetMachine>(
        function: &Function,
        context: &CompileContext<M>,
    ) -> Result<Self, IrError> {
        let machine = context.machine();
        let registry = context.abi_registry();
        let store = function.types.borrow();
        let conv = crate::pipeline::conv_registry::resolve(registry, &function.calling_convention)?;
        let signature = crate::pipeline::sig_view::signature_view_with_store(function, &store)?;
        let plan = crate::pipeline::abi_target::plan_for_signature(
            machine,
            registry,
            &conv,
            &signature,
            forge_abi::TyView::from_ir_type(&store, TypeId::PTR),
        )
        .map_err(|e| IrError::Semantic(e.to_string()))?;
        Self::from_plan(
            function,
            &store,
            context.target_for(&store.data_layout)?,
            &plan,
        )
    }

    pub(super) fn from_plan(
        function: &Function,
        store: &TypeStore,
        target: Arc<TargetSpec>,
        plan: &AbiPlan,
    ) -> Result<Self, IrError> {
        let sig = store
            .signature_opt(function.signature)
            .ok_or_else(|| IrError::Internal("function contract signature missing".into()))?;
        let params = sig
            .params
            .iter()
            .enumerate()
            .map(|(i, (ty, _))| ValueContract::read(store, *ty, function.param_attrs.get(i)))
            .collect::<Result<Vec<_>, _>>()?;
        let returns = sig
            .returns
            .iter()
            .enumerate()
            .map(|(i, &ty)| ValueContract::read(store, ty, function.ret_attrs.get(i)))
            .collect::<Result<_, _>>()?;
        // 声明、定义与调用共用引擎原始计划，包括 byval 的完整载体；链接层不补算。
        Ok(Self {
            target,
            params,
            returns,
            variadic: sig.variadic,
            plan: plan.clone(),
        })
    }

    /// 先比较源语义再比较物理计划。同宽整数/浮点或两个同名约定不自动等价。
    pub fn matches(&self, other: &Self) -> bool {
        self.target.same_call_domain(&other.target)
            && self.params == other.params
            && self.returns == other.returns
            && self.variadic == other.variadic
            && self.plan.same_call_contract(&other.plan)
    }
}

#[cfg(test)]
mod tests;
