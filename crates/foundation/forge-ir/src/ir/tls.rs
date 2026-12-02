//! TLS 地址保留符号身份与访问模型，不能通过普通全局地址指令隐式编码。

pub use super::tls_model::TlsModel;
pub use super::tls_relocation::TlsRelocationKind;
use crate::{DataFlowGraph, GlobalId, Immediate, Instruction, Opcode, TypeId};

/// 前端取址、产物验证与链接消费共用TLS能力失败身份，细节由各契约边界补充。
/// 未提供真实线程实例／链接协议时不能回落为普通全局地址。
pub fn unsupported(detail: impl Into<String>) -> crate::IrError {
    crate::IrError::capability("TLS", detail.into())
}

/// 对当前线程的一个全局 TLS 对象取址；指针位宽由函数的目标布局决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TlsAddress {
    pub global: GlobalId,
    pub model: TlsModel,
}

impl crate::Module {
    /// 模块边界同时校验指令和符号身份；函数级验证器不持有全局符号表。
    pub fn validate_tls_addresses(&self) -> Result<(), crate::IrError> {
        for function in self.iter_functions() {
            for (_, instruction) in function.dfg.insts() {
                // 原生 TLS 不能套普通全局地址的绝对／GOT 重定位，否则链接后仍非线程地址。
                if instruction.opcode == Opcode::GlobalAddr
                    && let [Immediate::Global(global)] = instruction.immediates.as_slice()
                    && self
                        .get_global(*global)
                        .is_some_and(|g| g.symbol.tls_model.is_some())
                {
                    return Err(crate::IrError::Semantic(
                        "TLS symbol addresses require tls_addr with an explicit model".into(),
                    ));
                }
                if instruction.opcode != Opcode::TlsAddr {
                    continue;
                }
                let address = TlsAddress::decode_inst(instruction, &function.dfg)
                    .map_err(|detail| crate::IrError::Semantic(detail.into()))?;
                let global = self.get_global(address.global).ok_or_else(|| {
                    crate::IrError::Semantic(format!("unknown TLS global {}", address.global.0))
                })?;
                if global.symbol.tls_model.is_none() || global.addr_space != 0 {
                    return Err(crate::IrError::Semantic(format!(
                        "tls_addr requires a TLS symbol in pointer address space 0: {}",
                        global.name
                    )));
                }
            }
        }
        Ok(())
    }
}

impl TlsAddress {
    /// 规范形态为 [Global, model]；禁止函数引用、缺字段与未知模型。
    pub fn decode(immediates: &[Immediate]) -> Result<Self, &'static str> {
        let [Immediate::Global(global), Immediate::Uint(model)] = immediates else {
            return Err("tls_addr requires a global symbol and an explicit TLS model");
        };
        let model = TlsModel::from_wire_tag(*model).ok_or("unknown TLS address model")?;
        Ok(Self {
            global: *global,
            model,
        })
    }

    /// 构建、二进制读取与 lowering 共享形态校验；不允许整数结果冒充目标指针。
    pub fn decode_inst(
        instruction: &Instruction,
        dfg: &DataFlowGraph,
    ) -> Result<Self, &'static str> {
        if instruction.opcode != Opcode::TlsAddr
            || !instruction.operands.is_empty()
            || instruction.results.len() != 1
            || dfg.value_type(instruction.results[0]) != Some(TypeId::PTR)
            || !instruction.flags.is_empty()
            || !instruction.mem_flags.is_empty()
        {
            return Err("tls_addr requires no operands or flags and one PTR result");
        }
        Self::decode(&instruction.immediates)
    }

    pub fn immediates(self) -> [Immediate; 2] {
        [
            Immediate::Global(self.global),
            Immediate::Uint(u64::from(self.model.wire_tag())),
        ]
    }
}
