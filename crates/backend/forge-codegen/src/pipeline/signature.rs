//! 编译产物携带的目标感知签名。
//!
//! [`JitSig`] 保留源类型、外部类型投影、物化前后入口计划和产物的基础目标事实。
//! 类型投影没有寄存器、栈和隐藏参数的完整语义，不能代替 entry_plan。JIT 绑定
//! 使用请求规划器核对物化前的完整计划，显示用类型投影也从该计划产生。

pub(crate) mod abi;
mod contract;
pub use contract::FunctionContract;
pub(crate) use contract::same_value;

use crate::TargetSpec;
use forge_ir::ir::types::TypeEntry;
use forge_ir::{CallConvId, Function, TypeId, TypeStore};
use std::sync::Arc;

/// 自包含类型描述（不携带 `TypeId`，可跨类型库比较）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JitType {
    Void,
    Bool,
    Int {
        /// 与 IR 保持同宽；逻辑整数不受单个物理寄存器的 u16 位宽约束。
        bits: u32,
    },
    /// 格式属于语言类型身份；相同总位宽和 ABI 落点不足以证明可以互绑。
    Float {
        format: forge_ir::ir::types::FloatFmt,
    },
    Ptr {
        addr_space: u32,
    },
    Function {
        params: Vec<JitType>,
        rets: Vec<JitType>,
        variadic: bool,
    },
    Struct {
        size: u32,
        /// 与 TypeStore 保持同宽，不能将高对齐对象饱和成 65535。
        align: u32,
        packed: bool,
        fields: Vec<JitType>,
    },
    /// 枚举：C 无字段枚举（`#[repr(u8)]` 等）的 ABI 就是 repr 整数；
    /// 带字段的 Rust 枚举需要 `jit_rust_abi` 的反射桥（M3）。
    Enum {
        repr: Box<JitType>,
        variants: Vec<JitEnumVariant>,
    },
    /// 共用体：C ABI 的按值分类依赖成员（SysV 的 INTEGER/SSE 合并），
    /// 由 `plan_jit_abi`（M2）处理；M1 只允许按引用使用。
    Union {
        size: u32,
        align: u32,
        fields: Vec<JitType>,
    },
    Array {
        elem: Box<JitType>,
        len: u64,
    },
    Vector {
        elem: Box<JitType>,
        lanes: u32,
    },
    /// 当前阶段无法表达的形态（128 位/聚合 ABI 展开等），携带原因。
    UnsupportedAbi(std::borrow::Cow<'static, str>),
}

/// 枚举变体描述（反射桥生成；C 无字段枚举只需 discriminant）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitEnumVariant {
    pub name: String,
    pub discriminant: i128,
    pub fields: Vec<JitType>,
}

impl JitType {
    /// 只规范化语言标量别名，不分类聚合或拆分宽整数。实际载体必须取自 AbiPlan。
    pub fn to_abi(self) -> JitType {
        match self {
            JitType::Bool => JitType::Int { bits: 8 },
            JitType::Function { .. } => JitType::Ptr { addr_space: 0 },
            JitType::Enum { repr, variants } => {
                if variants.iter().all(|v| v.fields.is_empty()) {
                    repr.to_abi()
                } else {
                    JitType::UnsupportedAbi("带字段枚举需 jit_rust_abi 反射桥（M3）".into())
                }
            }
            JitType::Union { .. } => {
                JitType::UnsupportedAbi("union 按值需 plan_jit_abi（M2）；按引用用 ByRef".into())
            }
            other => other,
        }
    }

    /// 从产物 `TypeStore` 构造（递归；深度上限防递归类型）。
    pub fn from_ir(store: &TypeStore, ty: TypeId) -> JitType {
        Self::from_ir_depth(store, ty, 0)
    }

    fn from_ir_depth(store: &TypeStore, ty: TypeId, depth: u32) -> JitType {
        if depth > 64 {
            return JitType::UnsupportedAbi("类型嵌套过深".into());
        }
        if ty == TypeId::BOOL {
            return JitType::Bool;
        }
        if ty == TypeId::VOID {
            return JitType::Void;
        }
        match store.get(ty) {
            TypeEntry::Int { bits } => {
                if *bits == 1 {
                    JitType::Bool
                } else {
                    JitType::Int { bits: *bits }
                }
            }
            TypeEntry::Float { fmt } => JitType::Float { format: *fmt },
            TypeEntry::Pointer { addr_space } => JitType::Ptr {
                addr_space: *addr_space,
            },
            TypeEntry::Function {
                params,
                rets,
                is_vararg,
            } => JitType::Function {
                params: params
                    .iter()
                    .map(|p| Self::from_ir_depth(store, *p, depth + 1))
                    .collect(),
                rets: rets
                    .iter()
                    .map(|r| Self::from_ir_depth(store, *r, depth + 1))
                    .collect(),
                variadic: *is_vararg,
            },
            TypeEntry::Struct {
                fields, is_packed, ..
            } => JitType::Struct {
                size: store.size_bytes(ty),
                align: store.alignment(ty),
                packed: *is_packed,
                fields: fields
                    .iter()
                    .map(|f| Self::from_ir_depth(store, f.ty, depth + 1))
                    .collect(),
            },
            TypeEntry::Array { elem, len } => JitType::Array {
                elem: Box::new(Self::from_ir_depth(store, *elem, depth + 1)),
                len: *len,
            },
            TypeEntry::Vector { elem, len } => JitType::Vector {
                elem: Box::new(Self::from_ir_depth(store, *elem, depth + 1)),
                lanes: *len,
            },
            TypeEntry::ScalableVector { .. } => JitType::UnsupportedAbi("可扩展向量".into()),
            TypeEntry::Token | TypeEntry::Metadata | TypeEntry::Opaque => JitType::Void,
        }
    }
}

/// 一段签名面：形参、返回、变参标志。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitSigShape {
    pub params: Vec<JitType>,
    pub returns: Vec<JitType>,
    pub variadic: bool,
}

impl JitSigShape {
    pub fn from_function(func: &Function, variadic: bool, abi: bool) -> Option<Self> {
        let store = func.types.borrow();
        Self::from_store(&store, func, variadic, abi)
    }

    /// 用**已取好的**类型快照构造（编译入口只取一次，读路径预算 1 次）。
    pub fn from_store(
        store: &TypeStore,
        func: &Function,
        variadic: bool,
        abi: bool,
    ) -> Option<Self> {
        let map = |ty: TypeId| {
            let t = JitType::from_ir(store, ty);
            if abi { t.to_abi() } else { t }
        };
        // 调用方交付的快照是本次投影的唯一来源，不能再经 Function 的便捷方法取锁。
        let signature = store.signature_opt(func.signature)?;
        let params: Vec<JitType> = signature.params.iter().map(|(ty, _)| map(*ty)).collect();
        let returns: Vec<JitType> = signature.returns.iter().copied().map(map).collect();
        if abi
            && params
                .iter()
                .chain(returns.iter())
                .any(|t| matches!(t, JitType::UnsupportedAbi(_)))
        {
            return None;
        }
        Some(Self {
            params,
            returns,
            variadic,
        })
    }
}

/// v32 的完整签名：源码 + ABI + 目标事实。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitSig {
    /// 模块链接使用的精确源接口与物理计划；不依赖 Rust JIT 类型反射。
    pub contract: FunctionContract,
    pub source: JitSigShape,
    /// 外部 ABI 类型投影；栈参数不会因内部物化而从签名中消失。
    /// 含当前绑定层无法表达的形态时为 `None`。
    pub abi: Option<JitSigShape>,
    /// 物化前的完整入口计划，参数序号对应 source.params。
    pub original_entry_plan: forge_abi::AbiPlan,
    /// 发射实际消费的合法化后入口计划，含已解析约定名、寄存器、栈和隐藏参数。
    /// 从编译状态复制，不能从类型投影重算：投影会丢掉 sret/byval/扩展属性。
    /// 参数序号属于合法化后的函数，不能直接按 source.params 的索引解释。
    pub entry_plan: forge_abi::AbiPlan,
    pub conv: CallConvId,
    pub variadic: bool,
    /// 请求允许的扩展保守地作为执行前提；布局和环境只从此描述取得。
    pub target: Arc<TargetSpec>,
}

impl JitSig {
    /// 恢复声明时保留源约定拼写，实际落点仍由精确契约保存的原始计划核对。
    pub fn declaration(
        &self,
        name: &str,
        types: forge_ir::TypeContext,
    ) -> Result<Function, forge_ir::IrError> {
        self.validate()?;
        let mut function = self.contract.declaration(name, types)?;
        let mut signature = function
            .types
            .borrow()
            .get_signature(function.signature)
            .clone();
        signature.calling_convention = self.conv.clone();
        function.signature = function.types.borrow_mut().register_signature(signature);
        function.calling_convention = self.conv.clone();
        self.validate_source(&function)?;
        Ok(function)
    }

    /// 进程内响应与字节帧共用结构一致性检查，不让传输方式决定契约强度。
    pub(crate) fn validate(&self) -> Result<(), forge_ir::IrError> {
        if !self
            .contract
            .agrees_with(&self.target, &self.original_entry_plan)
        {
            return Err(forge_ir::IrError::Semantic(
                "signature and exact contract disagree".into(),
            ));
        }
        if self.variadic != self.source.variadic
            || self.variadic != self.original_entry_plan.variadic
            || self.variadic != self.entry_plan.variadic
            || self
                .abi
                .as_ref()
                .is_some_and(|shape| shape.variadic != self.variadic)
        {
            return Err(forge_ir::IrError::Semantic(
                "signature variadic flags disagree".into(),
            ));
        }
        Ok(())
    }

    /// 核对外部编译响应是否属于请求函数；只比较源类型／属性与声明约定，
    /// 不使用本地规划器重算远端的实际计划。机器码真实性仍由编译后端负责。
    pub fn validate_source(&self, function: &Function) -> Result<(), forge_ir::IrError> {
        let store = function.types.borrow();
        self.validate_source_with_store(function, &store)
    }

    pub(crate) fn validate_source_with_store(
        &self,
        function: &Function,
        store: &TypeStore,
    ) -> Result<(), forge_ir::IrError> {
        self.validate()?;
        let expected = FunctionContract::from_plan(
            function,
            store,
            self.target.clone(),
            &self.original_entry_plan,
        )?;
        let variadic = store.get_signature(function.signature).variadic;
        let shape = JitSigShape::from_store(store, function, variadic, false);
        if expected != self.contract
            || shape.as_ref() != Some(&self.source)
            || self.conv != function.calling_convention
            || self.variadic != variadic
        {
            return Err(forge_ir::IrError::Semantic(
                "compiled signature differs from requested source contract".into(),
            ));
        }
        Ok(())
    }

    /// 从原始函数、合法化后函数与物化前后入口计划构造。两份计划必须来自
    /// 同一请求；保持 crate 内部入口，避免外部提供无关计划。
    ///
    /// 源函数与合法化结果共用类型库；指令选择持有最终快照，本构造只读该快照。
    /// 编译期间新增的类型已经落定，不能重新查询共享 TypeContext 得到另一时刻的表。
    pub(crate) fn from_store<M: crate::machine::target::TargetMachine>(
        source: &Function,
        store: &TypeStore,
        context: &crate::CompileContext<M>,
        original_entry_plan: forge_abi::AbiPlan,
        entry_plan: forge_abi::AbiPlan,
    ) -> Result<Self, forge_ir::IrError> {
        let variadic = store.get_signature(source.signature).variadic;
        let target = context.target_for(&store.data_layout)?;
        let contract =
            FunctionContract::from_plan(source, store, target.clone(), &original_entry_plan)?;
        let source_shape =
            JitSigShape::from_store(store, source, variadic, false).unwrap_or_else(|| {
                JitSigShape {
                    params: Vec::new(),
                    returns: Vec::new(),
                    variadic,
                }
            });
        // 内部入口只剩寄存器载体，不能再用它的参数数目表示外部签名。
        // 外部投影消费物化前的整签名计划，保留栈值、间接指针和寄存器拆分。
        let abi_shape = abi::shape(&source_shape, &original_entry_plan);
        Ok(Self {
            contract,
            source: source_shape,
            abi: abi_shape,
            original_entry_plan,
            entry_plan,
            conv: source.calling_convention.clone(),
            variadic,
            target,
        })
    }
}

#[cfg(test)]
mod abi_tests;
#[cfg(test)]
mod width_tests;
#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn jit_shape_preserves_large_alignment_on_32_and_64_bit_targets() {
        for pointer_bytes in [4, 8] {
            let mut store = TypeStore::new();
            store
                .data_layout
                .pointer_layout
                .insert(0, (pointer_bytes, pointer_bytes));
            store.data_layout.aggregate_align = 65536;
            let ty = store.struct_anon(vec![TypeId::I8], false);
            assert!(matches!(
                JitType::from_ir(&store, ty),
                JitType::Struct { align: 65536, .. }
            ));
        }
    }
}
