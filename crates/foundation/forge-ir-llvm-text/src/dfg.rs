//! DFG 调试文本。

use forge_ir::ir::dfg::{DataFlowGraph, ValueDef};
use std::fmt;

// ============================================================
// Debug Display for DFG
// ============================================================

/// `DataFlowGraph` 的调试文本包装器。
///
/// 本 crate 不能为 forge-ir 的 `DataFlowGraph` 实现 `Display`（孤儿规则），
/// 需要调试输出的调用方用 `DfgDisplay(&dfg)`。
#[allow(dead_code)] // 诊断/测试辅助；库内没有生产构造点。
pub struct DfgDisplay<'a>(pub &'a DataFlowGraph);

impl fmt::Display for DfgDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "DFG: {} values, {} insts, {} blocks",
            self.0.value_count(),
            self.0.inst_count(),
            self.0.block_count()
        )?;

        writeln!(f, "Values:")?;
        for (v, vd) in self.0.values() {
            let def_str = match vd.def {
                ValueDef::Inst(i, idx) => format!("inst {}.{}", i, idx),
                ValueDef::Param(b, idx) => format!("block {} param {}", b, idx),
                ValueDef::AggConst(id) => format!("agg const {id:?}"),
                ValueDef::UndefNamed(id) => format!("undef named {}", id.0),
            };
            writeln!(f, "  {} = {} : t{}", v, def_str, vd.ty.index())?;
        }
        Ok(())
    }
}
