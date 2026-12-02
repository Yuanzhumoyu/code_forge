//! 指令选择前扫描局部槽与显式传出区，保持同一份目标帧坐标和边界检查。
use crate::IrError;
use crate::pipeline::compiler::CompileState;
use forge_ir::Function;

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    /// 在指令选择之前排好局部槽与显式传出区，使已知不可表示的整帧先失败。
    /// 否则窄立即数后端会先把巨型地址展开成成千上万条指令，直到最终帧阶段才报错。
    pub(crate) fn prepare_local_frame(&mut self, func: &Function) -> Result<(), IrError> {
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
        let (depth, offsets) = slots.allocate(self.ctx.slot_bytes as u32, bounds)?;
        for (ii, offset) in offsets {
            bounds.offset(offset - i64::from(self.ctx.stack_slot_shift))?;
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
