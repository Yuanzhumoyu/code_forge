//! 指令选择前扫描局部槽与显式传出区，保持同一份目标帧坐标和边界检查。
use crate::IrError;
use crate::pipeline::compiler::CompileState;
use forge_ir::Function;

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    /// 按目标栈增长方向平移局部槽偏移（`Down` 减去 `stack_slot_shift`，`Up` 加上 `stack_slot_shift`）。
    /// 局部槽预扫描、Alloca/StackAddr/VaStart 降级与调试栈对象位置共享同一公式。
    pub(crate) fn shift_local_offset(&self, offset: i64) -> Option<i64> {
        let shift = i64::from(self.ctx.stack_slot_shift);
        match self.stack_growth {
            forge_isa_runtime::machine::frame::StackGrowth::Down => offset.checked_sub(shift),
            forge_isa_runtime::machine::frame::StackGrowth::Up => offset.checked_add(shift),
        }
    }

    /// 计算 `VaStart` 变参对象在帧内的最终偏移（对称支持 `StackGrowth::Down` 与 `Up`）。
    pub(crate) fn va_object_offset(&self, depth: u32, size: u32) -> Option<i64> {
        let base_off = match self.stack_growth {
            forge_isa_runtime::machine::frame::StackGrowth::Down => -i64::from(depth),
            forge_isa_runtime::machine::frame::StackGrowth::Up => {
                i64::from(depth.saturating_sub(size))
            }
        };
        self.shift_local_offset(base_off)
    }

    /// 查询指定 `Alloca` 槽经 `stack_slot_shift` 与 `stack_growth` 平移后的最终 `i32` 调试偏移。
    pub(crate) fn stack_object_offset(&self, raw: forge_ir::Inst) -> Result<i32, IrError> {
        let offset = *self
            .alloca_offsets
            .get(raw)
            .ok_or_else(|| IrError::Internal("missing allocated stack object".into()))?;
        self.shift_local_offset(offset)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| IrError::Internal("stack object offset overflow".into()))
    }

    /// 在指令选择之前排好局部槽与显式传出区，使已知不可表示的整帧先失败。
    /// 否则窄立即数后端会先把巨型地址展开成成千上万条指令，直到最终帧阶段才报错。
    pub(crate) fn prepare_local_frame(
        &mut self,
        func: &Function,
        growth: forge_isa_runtime::machine::frame::StackGrowth,
    ) -> Result<(), IrError> {
        // 预扫描：StackAddr 最大槽深 + Alloca 帧槽分配。
        // Alloca 槽从 StackAddr 区之下（更负）连续分配（**槽单位**对齐取元数据
        // `TargetRegInfo::slot_bytes`，与指针宽度分别处理），避免与前段
        // 固定的 StackAddr 偏移（Immediate::Int，-4/-8...）重叠。
        // **前端局部槽的预扫描**（唯一实现，见 `pipeline/frame_slots.rs`）：`StackAddr` 区深度
        // 与 `Alloca` 槽。变参的 ABI 槽（保存区/对象）也用同一份结果排版，两边不会漂移。
        let types = self
            .ctx
            .type_store
            .clone()
            .ok_or_else(|| IrError::Internal("missing frame type layout".into()))?;
        let bounds =
            crate::pipeline::frame_bounds::FrameBounds::new(types.data_layout.pointer_size(0))?;
        let slots = crate::pipeline::frame_slots::scan_frontend_slots(
            func,
            self.ctx.slot_bytes as u32,
            bounds,
            |t| types.allocation_size(t),
        )?;
        let stackaddr_depth = slots.stackaddr_depth;
        // Iadd 模式那部分虽不在逐指令循环里，也要计入 locals 帧需求。
        self.ctx.max_stack_bytes = self.ctx.max_stack_bytes.max(stackaddr_depth.max(0) as u32);
        let (depth, offsets) =
            slots.allocate_with_growth(self.ctx.slot_bytes as u32, bounds, growth)?;
        for (ii, offset) in offsets {
            let shifted = self.shift_local_offset(offset).ok_or_else(|| {
                crate::pipeline::frame_bounds::invalid("stack slot offset overflow")
            })?;
            bounds.offset(shifted)?;
            self.alloca_offsets.insert(ii, offset);
        }
        if !slots.allocas.is_empty() {
            self.ctx.max_stack_bytes = self.ctx.max_stack_bytes.max(depth);
        }
        for (_, block) in func.dfg.blocks() {
            for &id in &block.inst_order {
                if let Some(bytes) = crate::pipeline::frame_slots::outgoing_arg_bytes(
                    &func.dfg,
                    func.dfg.inst_data(id),
                )? {
                    self.ctx.max_stack_arg_bytes = self.ctx.max_stack_arg_bytes.max(bytes);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::LowerCtx;
    use forge_ir::{RegClass, TypeId};

    /// 地址/数据分离架构（`addr_class != value_gpr_class`）：
    /// `TypeId::PTR` 路由至独立地址类，普通整数保持路由至数据类。
    #[test]
    fn lower_ctx_routes_pointer_and_integer_to_distinct_address_value_classes() {
        let mut ctx = LowerCtx::new();
        let addr_class = RegClass::GPR(64);
        let data_class = RegClass::GPR(32);
        ctx.addr_class = addr_class;
        ctx.value_gpr_class = data_class;
        assert_eq!(ctx.reg_class_for(&TypeId::PTR), addr_class);
        assert_eq!(ctx.reg_class_for(&TypeId::I32), data_class);
        assert_ne!(
            ctx.reg_class_for(&TypeId::PTR),
            ctx.reg_class_for(&TypeId::I32),
            "指针类型应走独立 addr_class，与整数数据类分离"
        );
    }
}
