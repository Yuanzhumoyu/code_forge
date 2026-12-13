//! 块映射与逐块 lowering：只创建/降级入口可达的布局块，删除优化遗留的
//! Unreachable 死块不再占用布局位置（也避免前块到后块的顺序落下被死块挡住）。

use crate::machine::lowering::TargetLowering;
use crate::pipeline::compiler::CompileState;
use forge_ir::{Block, Function, IrError};
use std::collections::HashSet;

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    pub(crate) fn create_blocks(&mut self, func: &Function) {
        // 块编号只标识实体；合法化会在已有块之间插入新块，实际降级/发射
        // 顺序必须跟随 Layout。按 arena 顺序会先处理使用块，再处理其定义。
        let mut reachable: HashSet<Block> = HashSet::new();
        let mut work = vec![func.entry()];
        while let Some(block) = work.pop() {
            if !reachable.insert(block) {
                continue;
            }
            work.extend(func.dfg.block_successors(block));
        }
        for &block_id in &func.layout.block_order {
            if !reachable.contains(&block_id) {
                continue;
            }
            let vblock_id = self.vcode.create_block(block_id);
            self.block_map.insert(block_id, vblock_id);
        }
    }

    pub(crate) fn lower_all_blocks(
        &mut self,
        func: &Function,
        lowering: &dyn TargetLowering<Inst = I>,
    ) -> Result<(), IrError> {
        for &block in &func.layout.block_order {
            if self.block_map.get(block).is_none() {
                continue;
            }
            if func.entry_block == Some(block) {
                self.vcode.switch_to_block(self.block_map[block]);
                self.capture_implicit_sret()?;
            }
            self.lower_block(
                block,
                func.dfg.block(block),
                &func.dfg,
                &func.use_lists,
                lowering,
            )?;
        }
        Ok(())
    }
}
