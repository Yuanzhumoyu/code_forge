//! 运行时的目标整数契约。指针、size_t/usize 和 C int 是三个不同概念；
//! 宿主 usize、寄存器宽度和缺省 TypeContext 都不能代替目标布局。

use crate::error::ForgeError;
use crate::prelude::*;

pub(crate) struct RuntimeLayout {
    data: DataLayout,
    pub size_ty: TypeId,
    instruction_trace: bool,
}

impl RuntimeLayout {
    pub fn new(data: DataLayout, instruction_trace: bool) -> Result<Self, ForgeError> {
        let &(bytes, align) = data.pointer_layout.get(&0).ok_or_else(|| {
            ForgeError::Message("runtime requires an explicit target pointer layout".into())
        })?;
        let size_ty = match bytes {
            1 => TypeId::I8,
            2 => TypeId::I16,
            4 => TypeId::I32,
            8 => TypeId::I64,
            _ => {
                return Err(ForgeError::Message(format!(
                    "unsupported runtime pointer size: {bytes}"
                )));
            }
        };
        if !align.is_power_of_two() {
            return Err(ForgeError::Message(format!(
                "invalid runtime pointer alignment: {align}"
            )));
        }
        Ok(Self {
            data,
            size_ty,
            instruction_trace,
        })
    }

    /// 目标指针字节宽（no_std 字节运行时按它选整字搬运宽度）。
    pub fn pointer_bytes(&self) -> u64 {
        self.data
            .pointer_layout
            .get(&0)
            .map_or(1, |&(bytes, _)| u64::from(bytes))
    }

    pub fn builder(&self, name: &str, sig: FunctionSignature) -> FunctionBuilder {
        let mut b = FunctionBuilder::new(name, TypeContext::new(), sig)
            .with_instruction_trace(self.instruction_trace);
        b.set_data_layout(self.data.clone());
        b
    }
}

/// memcmp 的 unsigned char 差值必须能表示 -255..=255，C int 至少 16 位。
/// 精确匹配受支持宽度，禁止将未知宽度静默提升到 I64。
pub(crate) fn c_int_type(bits: u16) -> Result<TypeId, ForgeError> {
    match bits {
        16 => Ok(TypeId::I16),
        32 => Ok(TypeId::I32),
        64 => Ok(TypeId::I64),
        _ => Err(ForgeError::Message(format!(
            "unsupported runtime C int width: {bits}"
        ))),
    }
}
