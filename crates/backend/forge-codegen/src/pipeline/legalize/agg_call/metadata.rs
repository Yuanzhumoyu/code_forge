//! 协议值成为普通 SSA 常量和调用实参，复用后端常量选择、分配和物理搬运能力。
use crate::IrError;
use forge_ir::*;

pub(crate) fn expand(
    func: &mut Function,
    edges: &super::super::plan::AbiEdges,
) -> Result<(), IrError> {
    // 按 IR 顺序物化，常量池和虚拟值编号不依赖计划表的存储方式。
    let calls: Vec<_> = func
        .dfg
        .blocks()
        .flat_map(|(_, b)| b.inst_order.iter().copied())
        .filter(|id| {
            edges
                .call_plans
                .get(*id)
                .is_some_and(|p| !p.hidden.variadic.is_empty())
        })
        .collect();
    for id in calls {
        let plan = &edges.call_plans[id];
        let block = func.dfg.inst_data(id).block;
        let tail = func.dfg.block(block).inst_order.len();
        let skip = usize::from(func.dfg.inst_data(id).opcode == Opcode::CallIndirect);
        let count = func.dfg.inst_data(id).operands.len() - skip;
        func.dfg
            .inst_mut(id)
            .param_attrs
            .resize(count, Default::default());
        for meta in &plan.hidden.variadic {
            let bits = meta.carrier.bits();
            if bits == 0
                || !bits.is_multiple_of(8)
                || meta.bytes.len() as u64 != u64::from(bits / 8)
            {
                return Err(IrError::Internal("元信息缺少完整对象位宽".into()));
            }
            let ty = super::super::carriers::ty(func, meta.carrier)?;
            let (opcode, constant) = match meta.carrier {
                forge_abi::Carrier::Vector { .. } => {
                    // 计划字节按有效位排序；向量字节按对象地址排序，二者不可混淆。
                    let endian = func.types.borrow().data_layout.endianness;
                    let mut bytes = meta.bytes.clone();
                    if endian == Endianness::Big {
                        bytes.reverse();
                    }
                    (Opcode::Vconst, func.constants.intern_vector(&bytes, endian))
                }
                forge_abi::Carrier::Integer { .. } | forge_abi::Carrier::Float { .. } => {
                    let float = matches!(meta.carrier, forge_abi::Carrier::Float { .. });
                    let constant = if bits <= 128 {
                        let mut bytes = [0u8; 16];
                        bytes[..meta.bytes.len()].copy_from_slice(&meta.bytes);
                        let value = u128::from_le_bytes(bytes);
                        if float {
                            func.constants.intern_float(value, bits as u16)
                        } else {
                            func.constants.intern_int(value as i128, bits)
                        }
                    } else {
                        // Big 是常量池的任意精度位容器；值的整数／浮点语义由
                        // opcode 和结果类型决定，不能把宽浮点改成整数 SSA 值。
                        let big = meta
                            .bytes
                            .iter()
                            .rev()
                            .fold(forge_ir::util::big::Big::U_ZERO, |value, byte| {
                                (value << 8) + forge_ir::util::big::Big::from(*byte)
                            });
                        func.constants.intern_big(big)
                    };
                    (
                        if float {
                            Opcode::Fconst
                        } else {
                            Opcode::Iconst
                        },
                        constant,
                    )
                }
            };
            let inst = func.make_inst(
                opcode,
                block,
                smallvec::smallvec![],
                smallvec::smallvec![Immediate::Const(constant)],
                &[ty],
                InstFlags::NONE,
            );
            let value = func.dfg.inst_data(inst).results[0];
            func.dfg.inst_mut(id).operands.push(value);
            func.dfg.inst_mut(id).param_attrs.push(Default::default());
        }
        func.refresh_inst_uses(id);
        let order = &mut func.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let at = order
            .iter()
            .position(|inst| *inst == id)
            .expect("call in block");
        order.splice(at..at, generated);
    }
    Ok(())
}
