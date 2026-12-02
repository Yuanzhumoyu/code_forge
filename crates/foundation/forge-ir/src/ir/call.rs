//! 调用点的结构化接口事实，不占用指令的整数立即数通道。
use super::function::ParamAttributes;
use crate::{CallConvId, TypeId};

/// 显式函数类型的固定前缀。编号属于调用者 TypeStore，与实参的类型分开保留，
/// 因而错误的显式类型不会被实际操作数覆盖；间接变参也有可靠的固定边界。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallSignature {
    pub params: Vec<TypeId>,
    pub variadic: bool,
}

/// 仅 Call/CallIndirect 使用。未指定约定沿用调用者；需要另一约定必须显式声明。
/// 直接调用的省略签名从模块声明取得，间接调用省略签名表示全部实参均为固定参数。
#[derive(Clone, Debug, Default)]
pub struct CallSite {
    pub convention: Option<CallConvId>,
    pub signature: Option<CallSignature>,
    pub ret_attrs: Vec<ParamAttributes>,
    /// musttail 的 `...` 转发要求；不能伪装为一个 void/undef 实参。
    pub forward_varargs: bool,
    /// 必须尾调用；代码生成不支持时拒绝，不能仅保留普通 tail 提示。
    pub must_tail: bool,
}
