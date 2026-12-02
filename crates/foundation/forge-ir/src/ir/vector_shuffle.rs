//! 固定向量混洗契约：两源共享元素类型，结果长度由掩码决定。
//!
//! 索引选取两源拼接后的 lane，不能先截成某条机器指令的立即数。
//! LLVM 的 poison／旧 undef 掩码使用 Int(-1) 表示，其他负数不是合法索引。
use crate::{DataFlowGraph, Immediate, Instruction, Opcode, TypeEntry, TypeId, TypeStore, Value};

impl crate::Function {
    /// 文本、二进制和编译入口在优化前调用；完整 Verifier 也复用同一解码器。
    pub fn validate_vector_shuffles(&self) -> Result<(), crate::IrError> {
        let types = self.types.borrow();
        for (_, instruction) in self.dfg.insts() {
            if instruction.opcode == Opcode::ShuffleVector {
                VectorShuffle::decode_inst(instruction, &self.dfg, &types)
                    .map_err(|detail| crate::IrError::Semantic(detail.into()))?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShuffleLane {
    Index(u32),
    Poison,
}

/// 构建、验证和合法化共享同一份完整形状校验，避免优化掩盖错误输入。
#[derive(Clone, Debug)]
pub struct VectorShuffle {
    pub inputs: [Value; 2],
    pub result: Value,
    pub element: TypeId,
    pub input_len: u32,
    pub lanes: Vec<ShuffleLane>,
}

impl VectorShuffle {
    pub fn decode_inst(
        instruction: &Instruction,
        dfg: &DataFlowGraph,
        types: &TypeStore,
    ) -> Result<Self, &'static str> {
        if instruction.opcode != Opcode::ShuffleVector
            || instruction.operands.len() != 2
            || instruction.results.len() != 1
            || !instruction.flags.is_empty()
            || !instruction.mem_flags.is_empty()
        {
            return Err("shufflevector requires two operands, one result and no flags");
        }
        let inputs = [instruction.operands[0], instruction.operands[1]];
        let result = instruction.results[0];
        let input_ty = dfg.value_type(inputs[0]).ok_or("untyped shuffle input")?;
        let Some(TypeEntry::Vector { elem, len }) = types.entry_opt(input_ty) else {
            return Err("shufflevector requires fixed vectors");
        };
        if *len == 0 || dfg.value_type(inputs[1]) != Some(input_ty) {
            return Err("shufflevector inputs must be nonempty vectors of the same type");
        }
        if !matches!(
            types.entry_opt(*elem),
            Some(TypeEntry::Int { .. } | TypeEntry::Float { .. } | TypeEntry::Pointer { .. })
        ) {
            return Err("shufflevector requires scalar vector elements");
        }
        let output_ty = dfg.value_type(result).ok_or("untyped shuffle result")?;
        let Some(TypeEntry::Vector {
            elem: output_elem,
            len: output_len,
        }) = types.entry_opt(output_ty)
        else {
            return Err("shufflevector result must be a fixed vector");
        };
        if output_elem != elem
            || instruction.immediates.is_empty()
            || usize::try_from(*output_len).ok() != Some(instruction.immediates.len())
        {
            return Err("shufflevector result element type and mask length must match");
        }
        let limit = u64::from(*len) * 2;
        let lanes = instruction
            .immediates
            .iter()
            .map(|immediate| match immediate {
                Immediate::Uint(index) if *index < limit => u32::try_from(*index)
                    .map(ShuffleLane::Index)
                    .map_err(|_| "shuffle index exceeds u32"),
                Immediate::Int(-1) => Ok(ShuffleLane::Poison),
                _ => Err("shuffle mask requires in-range unsigned indices or poison Int(-1)"),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            inputs,
            result,
            element: *elem,
            input_len: *len,
            lanes,
        })
    }
}
