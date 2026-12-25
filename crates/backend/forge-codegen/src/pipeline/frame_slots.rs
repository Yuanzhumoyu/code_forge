//! **前端局部槽的预扫描**（v20 V3 抽出）：`StackAddr` 区与 `Alloca` 区的深度账。
//!
//! 这件事有**两个消费者**，而且必须给出同一个答案：
//!
//! 1. `pipeline/lowering.rs`——它据此给 `Alloca` 分具体槽位、并把深度并进 `max_stack_bytes`
//!    （帧尺寸）；
//! 2. `pipeline/va_expand.rs`——变参的 ABI 槽（寄存器保存区 + `va_list` 对象）必须排在这些
//!    前端局部槽**之下**，否则两者重叠（保存区被局部变量覆盖 ⇒ `va_arg` 读出垃圾）。
//!
//! 两处各写一遍就等于"两份实现要对齐"，迟早漂移（本文件落地前 `va_expand` 里就是一份镜像）。
//! 所以这里是**唯一实现**：三部分都要扫到，
//!
//! - `StackAddr` 的**立即数**偏移（`-v + slot_bytes`，v ≥ 0 不计）；
//! - `Iadd(stack_addr(0), iconst(-N))` 模式（mini_c 的 `alloc_slot` 把真偏移放在 iconst 里，
//!   StackAddr 本身的立即数是 0——漏了这条 locals 区就不参与帧计算）；
//! - `Alloca`（从 StackAddr 区底连续向下分配，尾部保留一个槽单位）。

use super::frame_bounds::{FrameBounds, invalid};
use forge_ir::ir::dfg::ValueDef;
use forge_ir::*;

/// 即使关闭完整 verifier，传出区操作也必须携带可表示的帧大小和目标指针结果。
pub(crate) fn outgoing_arg_bytes(
    dfg: &forge_ir::ir::dfg::DataFlowGraph,
    inst: &forge_ir::ir::dfg::Instruction,
) -> Result<Option<u32>, IrError> {
    if inst.opcode != Opcode::OutgoingArgAddr {
        return Ok(None);
    }
    if !inst.operands.is_empty()
        || inst.results.len() != 1
        || dfg.value_type(inst.results[0]) != Some(TypeId::PTR)
    {
        return Err(IrError::Semantic(
            "outgoing_arg_addr 要求无操作数和一个 PTR 结果".into(),
        ));
    }
    let [Immediate::Uint(bytes)] = inst.immediates.as_slice() else {
        return Err(IrError::Semantic(
            "outgoing_arg_addr 要求一个区域字节数 Uint".into(),
        ));
    };
    u32::try_from(*bytes)
        .map(Some)
        .map_err(|_| IrError::Semantic("传出参数区域超出帧大小范围".into()))
}

/// 预扫描结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FrontendSlots {
    /// `StackAddr` 区深度（字节，正值；含 `-v + slot_bytes`）。
    pub stackaddr_depth: i64,
    /// `Alloca` 原始槽（指令 + 已验证的预留字节数，按 IR 序）。
    /// 字节数含对象及 align-1 填充；实际对齐地址由 stack_objects 在槽内生成。
    pub allocas: Vec<(Inst, u32)>,
}

impl FrontendSlots {
    /// 同时生成对象最低地址和局部区需求；lowering 与变参不能各自再算一遍偏移。
    pub(crate) fn allocate(
        &self,
        slot_bytes: u32,
        bounds: FrameBounds,
    ) -> Result<(u32, Vec<(Inst, i64)>), IrError> {
        self.allocate_with_growth(
            slot_bytes,
            bounds,
            forge_isa_runtime::machine::frame::StackGrowth::Down,
        )
    }

    /// 按目标栈增长方向分配局部槽偏移：向下增长使用负偏移，向上增长使用正偏移。
    pub(crate) fn allocate_with_growth(
        &self,
        slot_bytes: u32,
        bounds: FrameBounds,
        growth: forge_isa_runtime::machine::frame::StackGrowth,
    ) -> Result<(u32, Vec<(Inst, i64)>), IrError> {
        let mut depth = bounds.value(self.stackaddr_depth as u64)?;
        let mut offsets = Vec::with_capacity(self.allocas.len());
        for &(inst, bytes) in &self.allocas {
            let prev_depth = depth;
            depth = bounds.add(depth, bounds.align(bytes, slot_bytes)?)?;
            let offset = match growth {
                forge_isa_runtime::machine::frame::StackGrowth::Down => -i64::from(depth),
                forge_isa_runtime::machine::frame::StackGrowth::Up => i64::from(prev_depth),
            };
            offsets.push((inst, offset));
        }
        // StackAddr 的保留槽契约仍含一个尾槽；所有消费者共享同一个结果。
        let footprint = bounds.add(depth, slot_bytes)?;
        Ok((footprint, offsets))
    }
}

/// 扫一遍 IR；调用方提供对象分配步长，不能用标量访存大小代替。
pub(crate) fn scan_frontend_slots(
    func: &Function,
    slot_bytes: u32,
    bounds: FrameBounds,
    allocation_size: impl Fn(TypeId) -> u32,
) -> Result<FrontendSlots, IrError> {
    if slot_bytes == 0 {
        return Err(invalid("zero stack slot width"));
    }
    let unit = u64::from(slot_bytes);
    let mut stackaddr_depth: i64 = 0;
    // ② `Iadd(StackAddr, Iconst<0)`
    for (_, bd) in func.dfg.blocks() {
        for &ii in &bd.inst_order {
            let inst = func.dfg.inst_data(ii);
            if inst.opcode != Opcode::Iadd {
                continue;
            }
            let (mut stack_base, mut constant) = (None, None);
            for &op in &inst.operands {
                let Some(val) = func.dfg.value_data_opt(op) else {
                    continue;
                };
                let ValueDef::Inst(def_ii, _) = val.def else {
                    continue;
                };
                let def = func.dfg.inst_data(def_ii);
                match def.opcode {
                    Opcode::StackAddr => {
                        if let Some(Immediate::Int(offset)) = def.immediates.first() {
                            stack_base = Some(*offset);
                        }
                    }
                    Opcode::Iconst => {
                        if let Some(Immediate::Const(cid)) = def.immediates.first() {
                            // 常量必须按原始位宽符号扩展；i32(-N) 的 raw bits 不是 i64(-N)。
                            constant = func.constants.as_i64(*cid);
                        }
                    }
                    _ => {}
                }
            }
            if let (Some(base), Some(cval)) = (stack_base, constant) {
                let offset = base
                    .checked_add(cval)
                    .ok_or_else(|| invalid("stack address addition overflow"))?;
                bounds.offset(offset)?;
                if offset < 0 {
                    stackaddr_depth = stackaddr_depth.max(i64::from(
                        bounds.value(
                            offset
                                .unsigned_abs()
                                .checked_add(unit)
                                .ok_or_else(|| invalid("stack offset overflow"))?,
                        )?,
                    ));
                }
            }
        }
    }
    // ① 立即数 + ③ Alloca
    let mut allocas: Vec<(Inst, u32)> = Vec::new();
    for (_, bd) in func.dfg.blocks() {
        for &ii in &bd.inst_order {
            let inst = func.dfg.inst_data(ii);
            match inst.opcode {
                Opcode::StackAddr => {
                    if let Some(Immediate::Int(v)) = inst.immediates.first()
                        && *v < 0
                    {
                        stackaddr_depth = stackaddr_depth.max(i64::from(
                            bounds.value(
                                v.unsigned_abs()
                                    .checked_add(unit)
                                    .ok_or_else(|| invalid("stack offset overflow"))?,
                            )?,
                        ));
                    }
                }
                Opcode::Alloca => {
                    let info = AllocaInfo::decode(&inst.immediates).map_err(invalid)?;
                    if info.address_space != 0 {
                        return Err(invalid("alloca in nonzero address space is not supported"));
                    }
                    if !inst.operands.is_empty()
                        || inst.results.len() != 1
                        || func.dfg.value_type(inst.results[0]) != Some(TypeId::PTR)
                    {
                        return Err(invalid("alloca requires no operands and one PTR result"));
                    }
                    let bytes = u64::from(allocation_size(info.element))
                        .checked_mul(info.count)
                        .ok_or_else(|| invalid("alloca element count overflow"))?;
                    let align = if info.align == 0 {
                        func.types.borrow().alignment(info.element)
                    } else {
                        info.align
                    };
                    if !align.is_power_of_two() {
                        return Err(invalid("invalid alloca alignment"));
                    }
                    // 原始对象和合法化后的字节槽使用同一 footprint。预留 align-1，
                    // 对象地址在该槽内向上取整，无需假设 FP 或 slot_bytes 对齐。
                    let reserved = bounds.add(bounds.value(bytes.max(1))?, align - 1)?;
                    allocas.push((ii, reserved));
                }
                _ => {}
            }
        }
    }
    Ok(FrontendSlots {
        stackaddr_depth,
        allocas,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(count: u64, offset: i64, const_ty: TypeId) -> Function {
        let mut b = FunctionBuilder::new(
            "frame_probe",
            TypeContext::new(),
            FunctionSignature::new(&[], &[]),
        );
        b.create_entry_block();
        let base = b.stack_addr(-8);
        let n = b.const_int(offset, const_ty);
        b.iadd(base, n);
        let ptr = b.alloca(TypeId::I8, 1);
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        let ValueDef::Inst(id, _) = f.dfg.value_data(ptr).def else {
            unreachable!()
        };
        f.dfg.inst_mut(id).immediates[1] = Immediate::Uint(count);
        f
    }

    #[test]
    fn narrow_signed_offsets_include_stack_base_and_constant() {
        for ty in [TypeId::I8, TypeId::I16, TypeId::I32, TypeId::I64] {
            let f = probe(1, -64, ty);
            let slots = scan_frontend_slots(&f, 4, FrameBounds::new(4).unwrap(), |_| 1).unwrap();
            assert_eq!(slots.stackaddr_depth, 76);
        }
    }

    #[test]
    fn huge_allocations_and_offsets_fail_without_wrapping() {
        for width in [1, 2, 4, 8] {
            let bounds = FrameBounds::new(width).unwrap();
            for (count, size) in [(u64::MAX, 8), (u64::from(bounds.limit) + 1, 1)] {
                let f = probe(count, -1, TypeId::I32);
                assert!(scan_frontend_slots(&f, 1, bounds, |_| size).is_err());
            }
            let f = probe(1, i64::MIN, TypeId::I64);
            assert!(scan_frontend_slots(&f, 1, bounds, |_| 1).is_err());
            let slots = FrontendSlots {
                stackaddr_depth: 0,
                allocas: vec![(Inst::new(0), bounds.limit), (Inst::new(1), 1)],
            };
            assert!(slots.allocate(1, bounds).is_err());
        }
    }

    /// 帧槽按目标槽单位取整；对象写入范围仍是原始字节数，不能借用填充扩大访问。
    #[test]
    fn alloca_slot_footprint_rounds_up_to_each_target_unit() {
        let mut b = FunctionBuilder::new(
            "slots",
            TypeContext::new(),
            FunctionSignature::new(&[], &[]),
        );
        let (entry, _) = b.create_entry_block();
        b.switch_to_block(entry);
        b.alloca(TypeId::I8, 13);
        b.ret(&[]);
        let f = b.finish().unwrap();
        // 13 字节对象分别占 13/14/16/16/16 字节，另有一个起始槽单位。
        for (unit, expected) in [(1, 14), (2, 16), (4, 20), (8, 24), (16, 32)] {
            let bounds = FrameBounds::new(8).unwrap();
            let slots = scan_frontend_slots(&f, unit, bounds, |ty| f.types.borrow().size_bytes(ty))
                .unwrap();
            assert_eq!(slots.allocas[0].1, 13);
            assert_eq!(slots.allocate(unit, bounds).unwrap().0, expected);
        }
    }

    /// 向上增长栈（`StackGrowth::Up`）应分配非负递增偏移，与向下增长对称。
    #[test]
    fn allocate_with_upward_stack_growth_assigns_non_negative_offsets() {
        let bounds = FrameBounds::new(8).unwrap();
        let slots = FrontendSlots {
            stackaddr_depth: 8,
            allocas: vec![(Inst::new(0), 8), (Inst::new(1), 16)],
        };
        let (down_depth, down_offsets) = slots
            .allocate_with_growth(
                8,
                bounds,
                forge_isa_runtime::machine::frame::StackGrowth::Down,
            )
            .unwrap();
        let (up_depth, up_offsets) = slots
            .allocate_with_growth(
                8,
                bounds,
                forge_isa_runtime::machine::frame::StackGrowth::Up,
            )
            .unwrap();
        assert_eq!(down_depth, up_depth);
        assert_eq!(down_offsets, vec![(Inst::new(0), -16), (Inst::new(1), -32)]);
        assert_eq!(up_offsets, vec![(Inst::new(0), 8), (Inst::new(1), 16)]);
    }
}
