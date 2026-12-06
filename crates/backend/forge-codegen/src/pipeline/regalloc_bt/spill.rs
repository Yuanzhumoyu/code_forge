//! 从 `regalloc_bt.rs` 拆出（v25 M4：逐字搬移，不改行为）。

use crate::IrError;
use std::collections::HashMap;

use crate::pipeline::alloc_config::RegAllocConfig;
use crate::pipeline::alloc_result::{SpillEdit, SpillSlot};
use forge_ir::*;

/// **逐指令溢出编辑**（v23 M5 的 `SpillEdit`）：决策在分配器里做出、发射侧只按序执行。
///
/// 原来决策与执行混在发射侧（`emit_inst_with_spills` 现查最终表、现挑 scratch、现判
/// `settable`）——分配器真正的逐点状态反而用不上。搬到这里之后：① scratch 池不够 =
/// **分配期** fail-closed；② `settable` 预检也在这里（指令在手）；③ 将来要驱逐**活跃值**，
/// 只需多产出一条 `Store`。
///
/// scratch 只取目标声明的同文件物理寄存器，按值宽使用它的别名视图；不能把 GPR 编号
/// 当作 FPR 编号。每条指令的编辑顺序是 `Reload`（全部被溢出的值）→ `Bind`（每个被溢出的
/// 绑定）→ `Store`（被溢出的 def）。没被溢出的绑定**不**产生编辑：它的字段已由管线在发射
/// 前按 `inst_ops` 统一回写过（旧发射实现里那次重写是冗余的）。
pub(super) fn build_spill_edits<I: crate::machine::inst::MachineInst>(
    vcode: &crate::VCode<I>,
    inst_ops: &[smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>],
    assignments: &[Option<PReg>],
    spill_slots: &[Option<SpillSlot>],
    config: &RegAllocConfig,
) -> Result<Vec<Vec<SpillEdit>>, IrError> {
    use crate::machine::inst::OperandRole;
    // **逐点判据**（取证 ②）：此刻真的在栈上 = 有槽 **且** 没有寄存器。只看"有槽"会把
    // "曾被驱逐、之后 reload 回寄存器"的值也当成栈上的——那会把字段重定向到 scratch 并
    // 从槽里读**陈旧值**。
    // **判据回到"有槽"**（取证 ② 被推翻）：发射前的统一回写用的是**最终**分配表，所以
    // 只要某 vreg 有槽，就一律"从槽经 scratch 读"——这样才与回写无关地自洽。反过来按
    // "此刻没有寄存器"判，会让**早期**指令的字段停在**最终**（可能更晚的）寄存器号上，
    // 读到那个时刻的垃圾（实测：单跑 atomic 用例直接 0xc0000005 访问违规）。
    let slot_of =
        |v: XReg| -> Option<SpillSlot> { spill_slots.get(v.index() as usize).copied().flatten() };
    let mut edits: Vec<Vec<SpillEdit>> = Vec::new();
    let mut gi = 0usize;
    // **溢出事件不产生编辑**（2026-10-11 取证；2026-10-19 两次实测复核）：槽是**权威副本**
    // （def 走 scratch 写槽、use 从槽读），寄存器里往往是**陈旧值**；在溢出点把寄存器写回槽
    // 会覆盖正确内容。两次尝试（"驱逐即落槽"与"仅首次落槽"）都打红了原本绿的用例
    //（第二次直接让 `jit_stack_param_loop_const_bound_with_call` 死循环），故整条回退。
    // 诊断探针保留在 `spill_vreg`（`FORGE_VERIFY_SPILL_LIVE`）。
    for block in vcode.blocks() {
        for inst in block.instructions.iter() {
            let mut e: Vec<SpillEdit> = Vec::new();
            if let Some(binds) = inst_ops.get(gi) {
                // 去重收集被溢出的 vreg（同一 vreg 的 use/def 共用同一个 scratch）。
                let mut spilled: smallvec::SmallVec<[XReg; 8]> = smallvec::SmallVec::new();
                for b in binds.iter() {
                    if slot_of(b.vreg).is_some() && !spilled.contains(&b.vreg) {
                        spilled.push(b.vreg);
                    }
                }
                if !spilled.is_empty() {
                    // ── scratch 规划 ──
                    //
                    // Use 在起点、Def 在终点：纯写结果可复用读完的输入暂存。
                    // 必须查完整机器操作数表，不能只查 binds：两地址指令的
                    // dst 即使只登记 Def，机器仍要读其旧值，复用会变成 src+src。
                    // 有固定/绑定约束、不同寄存器类或多个输出时保守保留独立槽。
                    let operands = inst.operands();
                    let needs_old = |v: XReg| {
                        binds.iter().any(|b| {
                            b.vreg == v
                                && (b.role == OperandRole::Use
                                    || operands
                                        .iter()
                                        .any(|o| o.field == b.field && o.role == OperandRole::Use))
                        })
                    };
                    let unconstrained = |v: XReg| {
                        binds.iter().filter(|b| b.vreg == v).all(|b| {
                            operands.iter().filter(|o| o.field == b.field).all(|o| {
                                o.constraint == crate::machine::inst::OperandConstraint::Any
                            })
                        })
                    };
                    let mut slot_of_v: HashMap<XReg, usize> = HashMap::new();
                    let mut next_slot = 0usize;
                    // ① 所有实际被读取的值同时占槽，包括绑定表省略 Use 的读改写。
                    for &v in spilled.iter().filter(|&&v| needs_old(v)) {
                        slot_of_v.insert(v, next_slot);
                        next_slot += 1;
                    }
                    let mut reused = std::collections::HashSet::new();
                    // ② 只有源和目标都无特殊约束、源不是另一个输出，才允许复用。
                    for b in binds
                        .iter()
                        .filter(|b| b.role == crate::machine::inst::OperandRole::Def)
                    {
                        if slot_of(b.vreg).is_none() || slot_of_v.contains_key(&b.vreg) {
                            continue;
                        }
                        let reuse = spilled.iter().copied().find(|&v| {
                            v.class() == b.vreg.class()
                                && needs_old(v)
                                && unconstrained(v)
                                && unconstrained(b.vreg)
                                && !reused.contains(&v)
                                && !binds.iter().any(|x| {
                                    x.vreg == v
                                        && (x.role == OperandRole::Def
                                            || operands.iter().any(|o| {
                                                o.field == x.field && o.role == OperandRole::Def
                                            }))
                                })
                        });
                        let slot = if let Some(v) = reuse {
                            reused.insert(v);
                            slot_of_v[&v]
                        } else {
                            let slot = next_slot;
                            next_slot += 1;
                            slot
                        };
                        slot_of_v.insert(b.vreg, slot);
                    }
                    // 槽可由同类的 use/def 复用；按真实值类检查别名，不能只比较号，
                    // 也不能假定 GPR 永远是 64 位或与指针同宽。
                    let mut scratch_for_slot: Vec<PReg> = Vec::with_capacity(next_slot);
                    for index in 0..next_slot {
                        let class = slot_of_v
                            .iter()
                            .find(|(_, slot)| **slot == index)
                            .expect("every spill slot has a value")
                            .0
                            .class();
                        // 单源纯搬入可以直接 reload 到固定目的视图；ABI 参数
                        // 池占满专用 scratch 后，仍无需破坏已准备好的参数。
                        let fixed_destination = if inst.is_move().is_some()
                            && next_slot == 1
                            && spilled.len() == 1
                            && needs_old(spilled[0])
                            && binds.iter().all(|bind| bind.role == OperandRole::Use)
                            && operands
                                .iter()
                                .filter(|operand| operand.role == OperandRole::Def)
                                .count()
                                == 1
                            && operands
                                .iter()
                                .filter(|operand| operand.role == OperandRole::Use)
                                .all(|operand| {
                                    binds.iter().any(|bind| {
                                        bind.field == operand.field && bind.vreg == spilled[0]
                                    })
                                }) {
                            operands
                                .iter()
                                .find(|operand| {
                                    operand.role == OperandRole::Def
                                        && !binds.iter().any(|bind| bind.field == operand.field)
                                })
                                .and_then(|operand| {
                                    inst.reg_field_physical(usize::from(operand.field))
                                })
                        } else {
                            None
                        };
                        let selected = fixed_destination
                            .iter()
                            .chain(config.scratch_regs.iter())
                            .filter_map(|candidate| config.topology.view_as(*candidate, class))
                            .find(|candidate| {
                                !scratch_for_slot
                                    .iter()
                                    .any(|used| config.topology.conflicts(*used, *candidate))
                                    && !config.protected_regs.get(&gi).is_some_and(|reserved| {
                                        reserved
                                            .iter()
                                            .any(|p| config.topology.conflicts(*p, *candidate))
                                    })
                            });
                        let Some(selected) = selected else {
                            break;
                        };
                        scratch_for_slot.push(selected);
                    }
                    if scratch_for_slot.len() != next_slot {
                        return Err(IrError::RegAlloc(format!(
                            "第 {gi} 条指令需要 {next_slot} 个 scratch 寄存器搬溢出值，\
                             但本 ISA 只有 {} 个可用且不覆盖固定活值（纯写 def 已尽量与 use 共用槽；还不够说明\
                             这条指令的**同时**活跃溢出操作数过多）：{inst:?}，绑定={binds:?}",
                            scratch_for_slot.len()
                        )));
                    }
                    let scratch_of = |v: XReg, i: usize| {
                        debug_assert_eq!(scratch_for_slot[i].class, v.class());
                        scratch_for_slot[i]
                    };
                    // 纯写输出没有旧值，不能 Reload；否则会覆盖复用槽内的输入。
                    for &v in spilled.iter().filter(|&&v| needs_old(v)) {
                        let slot = slot_of(v).expect("上面刚判过该 vreg 有溢出槽");
                        let i = slot_of_v[&v];
                        e.push(SpillEdit::Reload {
                            slot,
                            scratch: scratch_of(v, i),
                            class: v.class(),
                            width: v.bytes(),
                        });
                    }
                    let mut stored: smallvec::SmallVec<[XReg; 8]> = smallvec::SmallVec::new();
                    for b in binds.iter() {
                        let Some(i) = slot_of_v.get(&b.vreg).copied() else {
                            continue;
                        };
                        if !inst.is_reg_field_settable(usize::from(b.field)) {
                            return Err(IrError::RegAlloc(format!(
                                "第 {gi} 条指令的字段 {} 不可改写（固定物理字段）\
                                 却是被溢出值的落点",
                                b.field
                            )));
                        }
                        e.push(SpillEdit::Bind {
                            field: b.field,
                            scratch: scratch_of(b.vreg, i),
                            // **与该绑定的折入类一致**（`bind.class` = 值宽类，多类槽靠它定
                            // opsize；退到 vreg 的池宽类是 WA-35 的老病）。
                            class: b.class.unwrap_or_else(|| b.vreg.class()),
                        });
                        if b.role == OperandRole::Def && !stored.contains(&b.vreg) {
                            stored.push(b.vreg);
                            let slot = slot_of(b.vreg).expect("上面刚判过该 vreg 有溢出槽");
                            e.push(SpillEdit::Store {
                                slot,
                                scratch: scratch_of(b.vreg, i),
                                class: b.vreg.class(),
                                width: b.vreg.bytes(),
                            });
                        }
                    }
                }
            }
            edits.push(e);
            gi += 1;
        }
    }
    let _ = assignments;
    Ok(edits)
}

#[cfg(test)]
mod tests {
    mod fixed_move;
    use super::*;
    use crate::machine::inst::{InstOperand, MachineInst, OperandConstraint, OperandRole};
    use crate::machine::lowering::OperandBind;
    use forge_ir::{Block, PReg, RegClass, XReg};

    /// `add {a:out}, {b}, {c}` 的替身：**一条指令三个寄存器槽**（1 Def + 2 Use）。
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct ThreeOp;

    impl MachineInst for ThreeOp {
        fn operands(&self) -> smallvec::SmallVec<[InstOperand; 4]> {
            let cls = RegClass::GPR(64);
            let op = |field: u8, role: OperandRole| InstOperand {
                field,
                slot: Some(u32::from(field)),
                class: Some(cls),
                constraint: OperandConstraint::Any,
                role,
                settable: true,
            };
            // 契约：Use 在前、Def 在后。
            smallvec::smallvec![
                op(1, OperandRole::Use),
                op(2, OperandRole::Use),
                op(0, OperandRole::Def),
            ]
        }
        fn is_branch(&self) -> bool {
            false
        }
        fn branch_targets(&self) -> smallvec::SmallVec<[Block; 2]> {
            smallvec::smallvec![]
        }
        fn is_call(&self) -> bool {
            false
        }
        fn is_ret(&self) -> bool {
            false
        }
        fn is_reg_field_settable(&self, i: usize) -> bool {
            i < 3
        }
    }

    fn cfg(scratch: usize) -> RegAllocConfig {
        let mut c = RegAllocConfig::new(8, 8, 30, None);
        c.scratch_regs = std::sync::Arc::new(
            (9..9 + scratch as u32)
                .map(|n| PReg::new(n, RegClass::GPR(64)))
                .collect(),
        );
        c
    }

    /// 同号不同文件可同时装值；只声明整数 scratch 时，浮点溢出必须拒绝。
    #[test]
    fn scratch_selection_preserves_register_files() {
        let mut vcode: crate::VCode<ThreeOp> = crate::VCode::new();
        let block = vcode.create_block(Block::new(0));
        vcode.switch_to_block(block);
        vcode.push_inst(ThreeOp);
        for bits in [8, 16, 32, 64] {
            let integer = RegClass::GPR(bits);
            let float = RegClass::FPR(32);
            let binds = vec![smallvec::smallvec![
                OperandBind {
                    vreg: XReg::new(0, integer),
                    field: 1,
                    role: OperandRole::Use,
                    class: Some(integer)
                },
                OperandBind {
                    vreg: XReg::new(1, float),
                    field: 2,
                    role: OperandRole::Use,
                    class: Some(float)
                },
            ]];
            let slots = [
                Some(SpillSlot {
                    offset: 0,
                    size: u32::from(bits / 8),
                }),
                Some(SpillSlot { offset: 8, size: 4 }),
            ];
            let mut config = cfg(1);
            assert!(build_spill_edits(&vcode, &binds, &[], &slots, &config).is_err());
            std::sync::Arc::make_mut(&mut config.scratch_regs)
                .push(PReg::new(9, RegClass::FPR(64)));
            let edits = build_spill_edits(&vcode, &binds, &[], &slots, &config).unwrap();
            let reloads: Vec<_> = edits[0]
                .iter()
                .filter_map(|edit| {
                    if let SpillEdit::Reload { scratch, .. } = edit {
                        Some(*scratch)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(reloads, vec![PReg::new(9, integer), PReg::new(9, float)]);
            // 浮点固定活值不能被整数同号声明掩盖。
            config
                .protected_regs
                .insert(0, vec![PReg::new(9, RegClass::FPR(128))]);
            assert!(build_spill_edits(&vcode, &binds, &[], &slots, &config).is_err());
        }
    }

    /// 三地址加法只需同时装入两个源，纯写结果可复用其中一个寄存器。
    #[test]
    fn three_spilled_operands_reuse_a_dead_input_scratch() {
        let mut vcode: crate::VCode<ThreeOp> = crate::VCode::new();
        let b = vcode.create_block(Block::new(0));
        vcode.switch_to_block(b);
        vcode.push_inst(ThreeOp);

        let v = |n: u32| XReg::new(n, RegClass::GPR(64));
        let bind = |n: u32, field: u8, role: OperandRole| OperandBind {
            vreg: v(n),
            field,
            role,
            class: Some(RegClass::GPR(64)),
        };
        let inst_ops = vec![smallvec::smallvec![
            bind(0, 0, OperandRole::Def),
            bind(1, 1, OperandRole::Use),
            bind(2, 2, OperandRole::Use),
        ]];
        let slots: Vec<Option<SpillSlot>> = (0..3)
            .map(|i| {
                Some(SpillSlot {
                    offset: i * 8,
                    size: 8,
                })
            })
            .collect();

        // 只给两个 scratch：执行编辑序列并模拟 dst = lhs + rhs。
        let edits =
            build_spill_edits(&vcode, &inst_ops, &[], &slots, &cfg(2)).expect("2 个 scratch 够");
        let mut used: Vec<u32> = edits[0]
            .iter()
            .filter_map(|e| match e {
                SpillEdit::Bind { scratch, .. } => Some(scratch.num),
                _ => None,
            })
            .collect();
        used.sort_unstable();
        used.dedup();
        assert_eq!(used.len(), 2);
        let mut regs = HashMap::new();
        let mut fields = [0; 3];
        let mut memory = [999, 17, 25];
        for edit in &edits[0] {
            match edit {
                SpillEdit::Reload { slot, scratch, .. } => {
                    assert_ne!(slot.offset, 0, "纯写结果不能读取旧值");
                    regs.insert(scratch.num, memory[(slot.offset / 8) as usize]);
                }
                SpillEdit::Bind { field, scratch, .. } => fields[*field as usize] = scratch.num,
                _ => {}
            }
        }
        regs.insert(fields[0], regs[&fields[1]] + regs[&fields[2]]);
        for edit in &edits[0] {
            if let SpillEdit::Store { slot, scratch, .. } = edit {
                memory[(slot.offset / 8) as usize] = regs[&scratch.num];
            }
        }
        assert_eq!(memory, [42, 17, 25]);

        // 一个 scratch 无法同时装入两个不同源。
        let err = build_spill_edits(&vcode, &inst_ops, &[], &slots, &cfg(1))
            .expect_err("两个不同的输入必须同时在寄存器中");
        let msg = format!("{err}");
        assert!(
            msg.contains("scratch") && msg.contains('2'),
            "错误信息应点明需要 2 个 scratch：{msg}"
        );
    }

    #[test]
    fn protected_physical_values_exclude_aliases_on_all_integer_widths() {
        let mut vcode: crate::VCode<ThreeOp> = crate::VCode::new();
        let block = vcode.create_block(Block::new(0));
        vcode.switch_to_block(block);
        vcode.push_inst(ThreeOp);
        for width in [8, 16, 32, 64] {
            let class = RegClass::GPR(width);
            let inst_ops = vec![smallvec::smallvec![OperandBind {
                vreg: XReg::new(0, class),
                field: 0,
                role: OperandRole::Def,
                class: Some(class),
            }]];
            let slots = [Some(SpillSlot {
                offset: 0,
                size: u32::from(width / 8),
            })];
            for reserved in [RegClass::GPR(8), RegClass::GPR(64), RegClass::FPR(64)] {
                let mut config = cfg(2);
                config
                    .protected_regs
                    .insert(0, vec![PReg::new(9, reserved)]);
                let edits = build_spill_edits(&vcode, &inst_ops, &[], &slots, &config).unwrap();
                let register = edits[0]
                    .iter()
                    .find_map(|e| match e {
                        SpillEdit::Bind { scratch, .. } => Some(*scratch),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(
                    register,
                    PReg::new(if reserved.is_int() { 10 } else { 9 }, class)
                );
            }
        }
    }

    /// in-place 字段（`add dst, src`：dst 既读又写）**不能**与另一个 use 共用槽——
    /// 它的 scratch 必须持有旧值。
    #[test]
    fn inplace_def_does_not_alias_another_use_slot() {
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        struct InPlace;
        impl MachineInst for InPlace {
            fn operands(&self) -> smallvec::SmallVec<[InstOperand; 4]> {
                let cls = RegClass::GPR(64);
                let op = |field: u8, role: OperandRole| InstOperand {
                    field,
                    slot: Some(u32::from(field)),
                    class: Some(cls),
                    constraint: OperandConstraint::Any,
                    role,
                    settable: true,
                };
                // dst（字段 0）既是 Use 又是 Def ⇒ in-place。
                smallvec::smallvec![
                    op(0, OperandRole::Use),
                    op(1, OperandRole::Use),
                    op(0, OperandRole::Def),
                ]
            }
            fn is_branch(&self) -> bool {
                false
            }
            fn branch_targets(&self) -> smallvec::SmallVec<[Block; 2]> {
                smallvec::smallvec![]
            }
            fn is_call(&self) -> bool {
                false
            }
            fn is_ret(&self) -> bool {
                false
            }
            fn is_reg_field_settable(&self, i: usize) -> bool {
                i < 2
            }
        }

        let mut vcode: crate::VCode<InPlace> = crate::VCode::new();
        let b = vcode.create_block(Block::new(0));
        vcode.switch_to_block(b);
        vcode.push_inst(InPlace);

        let v = |n: u32| XReg::new(n, RegClass::GPR(64));
        let bind = |n: u32, field: u8, role: OperandRole| OperandBind {
            vreg: v(n),
            field,
            role,
            class: Some(RegClass::GPR(64)),
        };
        // dst(v0) 既 Use 又 Def；src(v1) 是另一个 use。
        let inst_ops = vec![smallvec::smallvec![
            bind(0, 0, OperandRole::Use),
            bind(1, 1, OperandRole::Use),
            bind(0, 0, OperandRole::Def),
        ]];
        let slots: Vec<Option<SpillSlot>> = (0..2)
            .map(|i| {
                Some(SpillSlot {
                    offset: i * 8,
                    size: 8,
                })
            })
            .collect();

        // in-place 的 dst 需要独立槽 ⇒ 2 个 use 各一槽，1 个 scratch 不够。
        let err = build_spill_edits(&vcode, &inst_ops, &[], &slots, &cfg(1))
            .expect_err("in-place 的 dst 不能与 src 共用槽");
        assert!(format!("{err}").contains("scratch"), "{err}");
        for omit_dst_use in [false, true] {
            let mut binds = inst_ops.clone();
            if omit_dst_use {
                // 真实 x86 模板可能只绑定 dst 的 Def，完整机器表仍有 Use。
                binds[0].remove(0);
            }
            let edits = build_spill_edits(&vcode, &binds, &[], &slots, &cfg(2)).unwrap();
            let reloads: Vec<_> = edits[0]
                .iter()
                .filter_map(|e| match e {
                    SpillEdit::Reload { scratch, .. } => Some(scratch.num),
                    _ => None,
                })
                .collect();
            assert_eq!(reloads.len(), 2);
            assert_ne!(reloads[0], reloads[1], "旧 dst 和 src 必须同时保留");
            assert!(build_spill_edits(&vcode, &binds, &[], &slots, &cfg(1)).is_err());
        }
    }
}
