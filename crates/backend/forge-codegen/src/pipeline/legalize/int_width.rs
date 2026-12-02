//! 合法化 pass：**整数位宽补位**（v27 M5 · 任意位宽整数）。
//!
//! 职责（对应 `docs/reference/ir-int-semantics.md` 的补位阶梯）：
//!
//! - **R1 精确**：值位宽已在目标机 `int_widths()` 里 ⇒ 原样交给映射层；
//! - **R2 就近升位**：不存在精确位宽时，取 `int_widths()` 中 **≥ 该位宽的最小者** `W↑`，
//!   把操作数 `zext|sext → iW↑`（按 opcode 或比较条件码选择）、把结果类型改成 `iW↑`，
//!   随后插一条 `ireduce → 原位宽` 并让原结果的**其它使用点**改用它；
//! - **R3 分字展开**由前置 WideSplit 处理；本 pass 不拆分多寄存器值。
//! - 访存独立展开：计算载体升位时，保留原对象字节数、端序及 volatile。
//!
//! 为什么要这一层：把非原生位宽（i1/i2/i3/i7…）的"扩位 + 截回"写在**后端**，
//! 前端（forge-rustc）就只需 `MIR → IR`，ISA-DSL 也只面对原生位宽。

use super::{LegalizeCtx, LegalizePass};
use crate::IrError;
use crate::machine::target::TargetMachine;
use crate::pipeline::agg_expand::ChangeSet;
use forge_ir::ir::opcode::Opcode;
use forge_ir::*;

/// 整数位宽补位 pass。
pub(crate) struct IntWidthPass;

/// 该 opcode 的"结果位宽由操作数决定、且结果与操作数同宽"的分类。
///
/// 只列**可以安全地升位再截回**的整数运算：它们的语义在 `mod 2^bits` 下封闭，
/// 升位后截回与按原位宽直接计算等价（比较的结果和 Select 条件是 i1，单独处理）。
fn widenable(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Iadd
            | Opcode::Isub
            | Opcode::Imul
            | Opcode::Band
            | Opcode::Bor
            | Opcode::Bxor
            | Opcode::Bnot
            | Opcode::Select
            | Opcode::Icmp
            | Opcode::Load
            | Opcode::Store
    )
}

/// Icmp 的符号性属于条件码；只看 opcode 会把窄负数零扩展成正数。
fn uses_signed_operands(inst: &Instruction) -> bool {
    inst.opcode == Opcode::Icmp
        && matches!(
            inst.immediates.first(),
            Some(Immediate::IntCC(
                IntCC::Slt | IntCC::Sle | IntCC::Sgt | IntCC::Sge
            ))
        )
}

impl<M: TargetMachine> LegalizePass<M> for IntWidthPass {
    fn name(&self) -> &'static str {
        "int-width"
    }

    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let caps = crate::pipeline::integer_caps::IntegerCaps::for_machine(ctx.machine)?;
        let widths: Vec<u32> = caps.widths().iter().map(|&w| u32::from(w)).collect();
        let types_ctx = func.types.clone();

        // (block, inst, 原位宽, 目标位宽, 是否符号升位)
        let mut jobs: Vec<(Block, Inst, u32, u32, bool)> = Vec::new();
        {
            let store = types_ctx.borrow();
            for (b, bd) in func.dfg.blocks() {
                for &ii in &bd.inst_order {
                    let inst = func.dfg.inst_data(ii);
                    if !widenable(inst.opcode) {
                        continue;
                    }
                    // 判位宽用第一个结果（算术）或第一个操作数（比较的结果是 i1）。
                    let probe = match inst.opcode {
                        // 比较的结果是 i1；存储没有结果 —— 两者都用第一个操作数判位宽。
                        Opcode::Icmp | Opcode::Store => inst.operands.first().copied(),
                        _ => inst.results.first().copied(),
                    };
                    let Some(v) = probe else { continue };
                    let Some(t) = func.dfg.value_type(v) else {
                        continue;
                    };
                    if !store.is_int(t) {
                        continue;
                    }
                    let Some(bits) = store.scalar_bits(t) else {
                        continue;
                    };
                    // i1 算术也要升位：AArch64/RISC-V 没有布尔减法指令。
                    // 原指令结果改为原生宽度，末尾 Ireduce 不在 widenable 集合，
                    // 因而不会反复升降位。i1 访存仍仅访问一个字节。
                    if widths.contains(&bits) {
                        continue; // R1：已是原生位宽
                    }
                    // R2：就近升位（取 ≥ bits 的最小原生位宽）；没有 ⇒ 属 **R3 分字展开**。
                    let to = match widths.iter().copied().filter(|w| *w > bits).min() {
                        Some(to) => to,
                        None => continue, // 宽于所有原生位宽：由前置 R3 处理。
                    };
                    let signed = uses_signed_operands(inst);
                    jobs.push((b, ii, bits, to, signed));
                }
            }
        }
        if jobs.is_empty() {
            return Ok(ChangeSet::default());
        }

        let mut new_insts = 0usize;
        let mut new_values = 0usize;
        let mut new_consts = 0usize;
        // 逆序处理；`pos` 在**处理时**按当前块序重算（前序作业可能已经插入了指令）。
        for (b, ii, from_bits, to_bits, signed) in jobs.into_iter().rev() {
            let pos = func
                .dfg
                .block(b)
                .inst_order
                .iter()
                .position(|x| *x == ii)
                .expect("升位作业的指令必须仍在所属块中");
            let from_ty = types_ctx.int_ty(from_bits);
            let to_ty = types_ctx.int_ty(to_bits);
            // 访存不能套用算术升位：i24 → i32 会越界，store 也没有结果可截回。
            // 与宽值拆分共用精确字节表示，并保留每个子访问的 volatile 属性。
            if matches!(func.dfg.inst_data(ii).opcode, Opcode::Load | Opcode::Store) {
                let change = super::wide_split::mem::widen_memory(func, ii, from_bits, to_bits);
                new_insts += change.new_insts;
                new_values += change.new_values;
                new_consts += change.new_consts;
                continue;
            }
            let (mut operands, is_cmp, is_select, loc) = {
                let inst = func.dfg.inst_data(ii);
                (
                    inst.operands.iter().copied().collect::<Vec<Value>>(),
                    inst.opcode == Opcode::Icmp,
                    inst.opcode == Opcode::Select,
                    inst.loc.clone(),
                )
            };

            // ① 操作数升位（逐个插 extend，稍后统一挪到本指令之前）
            let mut n_ext = 0usize;
            for (index, operand) in operands.iter_mut().enumerate() {
                // Select 的第一个参数始终是 i1 条件；即使结果也是 i1，
                // 也只能提升两个候选值，否则会破坏条件类型。
                if is_select && index == 0 {
                    continue;
                }
                let Some(ot) = func.dfg.value_type(*operand) else {
                    continue;
                };
                if ot != from_ty {
                    continue;
                }
                let ext_op = if signed {
                    Opcode::Sextend
                } else {
                    Opcode::Uextend
                };
                let ext = func.make_inst(
                    ext_op,
                    b,
                    smallvec::smallvec![*operand],
                    smallvec::smallvec![],
                    &[to_ty],
                    InstFlags::NONE,
                );
                let ev = func.dfg.inst_data(ext).results[0];
                func.dfg.inst_mut(ext).loc = loc.clone();
                *operand = ev;
                n_ext += 1;
            }
            new_insts += n_ext;
            new_values += n_ext;

            // ② 改写本指令：操作数换成升位后的值；结果类型改成 iW↑（比较保持 i1）
            func.dfg.inst_mut(ii).operands = smallvec::SmallVec::from_vec(operands);
            if !is_cmp {
                let r0 = func.dfg.inst_data(ii).results[0];
                func.dfg.set_value_type(r0, to_ty);
            }
            func.refresh_inst_uses(ii);

            // ③ 结果截回原位宽：`%t = ireduce iW↑ → i<原>`，原结果的**其它**使用点改用它。
            // 作业收集要求目标严格更宽，保证 extend/reduce 满足 IR 的转换契约。
            let mut trailing = 0usize;
            if !is_cmp {
                let r0 = func.dfg.inst_data(ii).results[0];
                let src = r0;
                let red = func.make_inst(
                    Opcode::Ireduce,
                    b,
                    smallvec::smallvec![src],
                    smallvec::smallvec![],
                    &[from_ty],
                    InstFlags::NONE,
                );
                let rv = func.dfg.inst_data(red).results[0];
                func.dfg.inst_mut(red).loc = loc.clone();
                trailing += 1;
                new_insts += 1;
                new_values += 1;
                // 先把所有使用点（含 reduce 自己）指到 rv，再把 reduce 的操作数改回 src。
                func.replace_all_uses(r0, rv);
                let inst = func.dfg.inst_mut(red);
                inst.operands[0] = src;
                func.refresh_inst_uses(red);
            }

            // ④ 把新指令放到正确位置：extend 在 `pos` 之前，其余在本指令之后（按创建顺序）。
            let total_new = n_ext + trailing;
            if total_new > 0 {
                let mut made: Vec<Inst> = Vec::with_capacity(total_new);
                for _ in 0..total_new {
                    let order = &mut func.dfg.block_mut(b).inst_order;
                    made.push(order.pop().expect("刚插入的指令必在块尾"));
                }
                made.reverse();
                // made = [ext0..ext_{n-1}, Ireduce]；比较没有末尾的 Ireduce。
                let mut at = pos;
                for &ni in made.iter().take(n_ext) {
                    func.dfg.block_mut(b).inst_order.insert(at, ni);
                    at += 1;
                }
                // 原指令现在位于 `at`；尾部指令依次插在它后面。
                for (after, &ni) in (at + 1..).zip(made.iter().skip(n_ext)) {
                    func.dfg.block_mut(b).inst_order.insert(after, ni);
                }
            }
        }

        Ok(ChangeSet {
            new_insts,
            new_values,
            new_consts,
            sret: false,
        })
    }
}

// **R3 分字展开已删除**（v27 M5）：它的做法是用 `bitcast [i64;2] ↔ i128` 拼宽值，
// 而 isel 没有那条 lowering（实测 `[cap:SPEC_LOWERING_RULE_MISSING]`）。宽值的合法化
// 已由前置 `wide_split` 承担；本文件只保留 R1/R2。
// 测试在同目录的独立文件里（v27 M5：`file_size_ratchet` 对管线文件有规模上限，
// 测试搬出去既满足棘轮也不干扰主逻辑阅读）。
#[cfg(test)]
#[path = "int_width_tests.rs"]
mod tests;
