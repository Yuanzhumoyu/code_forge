//! 调用点的**约定级破坏集合**合并（单独一处：`lowering.rs` 撞规模棘轮，
//! 且这件事本来就有独立语义）。
//!
//! ## 为什么必须有
//!
//! 被调方会写坏所有 **caller-saved** 寄存器，而这些寄存器在**本函数**里是可分配的。
//! 若调用点不把它们记进 clobber 表，分配器就会把"跨调用仍然活跃"的值留在
//! caller-saved 寄存器里 ⇒ 调用返回后读到被踩掉的值。
//! v27 M6 机器级实测症状：`StoreMemR { src: RAX, src2: RAX }`（store 的地址寄存器被
//! 上一条 load 的目标覆盖）⇒ 静默错值 / AV。
//!
//! ## 数据来源
//!
//! 机器辅助调用显式声明的契约优先，其次是 IR 调用点已物化计划，最后才是
//! 现有辅助调用的约定。不同约定不能混用，否则跨调用活跃值会被覆盖。

use forge_ir::RegClobber;

use crate::machine::inst::MachineInst;
use forge_isa_runtime::ctx::CallConvCtx;

/// 若本包里有调用指令，就把约定级破坏集并进 `pack_clobbers`（去重）。
pub(crate) fn merge_call_clobbers<I: MachineInst>(
    conv: &CallConvCtx,
    insts: &[I],
    pack_clobbers: &mut Vec<RegClobber>,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
) {
    if !insts.iter().any(MachineInst::is_call) {
        return;
    }
    let plan = conv
        .current_inst
        .and_then(|id| conv.materialized_calls.get(id));
    let fallback: Vec<_> = plan
        // 核心消费计划给出的物理坐标，不按主文件大小重算或复用 ABI 空间号。
        .map(|p| p.clobbers.iter().map(|r| r.physical()).collect())
        .unwrap_or_else(|| conv.clobbers.clone());
    if diagnostics.enabled(crate::Trace::CallClobber) {
        eprintln!(
            "[callclobber] 约定={} 破坏集={} 项",
            plan.map_or(conv.name.as_str(), |p| p.conv.as_str()),
            fallback.len()
        );
    }
    for inst in insts.iter().filter(|inst| inst.is_call()) {
        // Some(&[]) 是明确的保存契约；集合内容不能决定是否退回外层 ABI。
        for &clobber in inst.call_clobbers().unwrap_or(&fallback) {
            if !pack_clobbers.contains(&clobber) {
                pack_clobbers.push(clobber);
            }
        }
    }
}

#[cfg(test)]
mod tests;
