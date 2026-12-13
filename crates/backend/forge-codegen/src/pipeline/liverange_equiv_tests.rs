//! S2.1：稠密 liveness 的**参考实现**与随机 CFG 等价测试。
//!
//! 生产实现（`liverange.rs`）把 `HashSet<XReg>` 换成了位集合 + 前驱 worklist，
//! 并一次性物化区间。正确性判据是"与旧算法给出**逐位相同**的区间"——这里保留
//! 一份逐字复刻旧算法的参考实现（`HashMap`/`HashSet` 固定点），在确定种子生成的
//! 随机 CFG 上逐项比对 uses/defs/segments。
//!
//! 另有一条分配器确定性测试：高压力 CFG 上连续分配两次，结果（分配表、溢出槽、
//! 逐指令编辑、峰值压力）必须完全一致——这条覆盖 spill/eviction 路径。

use super::*;
use crate::machine::inst::{MachineInst, OperandRole};
use crate::machine::lowering::OperandBind;
use forge_ir::TypeId;
use forge_ir::entity::map::SecondaryMap;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

// ============================================================
// 参考实现：逐字复刻 S2.1 之前 `compute_live_intervals` 的算法
// ============================================================

fn reference_live_intervals<I: crate::MachineInst>(
    vcode: &crate::VCode<I>,
    inst_ops: &[SmallVec<[OperandBind; 2]>],
    param_xregs: &[XReg],
) -> HashMap<XReg, LiveInterval> {
    let blocks: Vec<_> = vcode.blocks().collect();
    let num_blocks = blocks.len();

    let mut ir_block_to_vblock: SecondaryMap<Block, usize> = SecondaryMap::new();
    for (idx, block) in blocks.iter().enumerate() {
        ir_block_to_vblock.insert(block.ir_block, idx);
    }

    let mut intervals: HashMap<XReg, LiveInterval> = HashMap::new();
    let mut block_uses: Vec<HashSet<XReg>> = vec![HashSet::new(); num_blocks];
    let mut block_defs: Vec<HashSet<XReg>> = vec![HashSet::new(); num_blocks];
    let mut block_last: Vec<HashMap<XReg, ProgPoint>> = vec![HashMap::new(); num_blocks];
    let mut block_last_def: Vec<HashMap<XReg, ProgPoint>> = vec![HashMap::new(); num_blocks];

    let mut global_inst = 0usize;
    for (block_idx, block) in blocks.iter().enumerate() {
        let block_u32 = block_idx as u32;
        let mut block_first_def: HashMap<XReg, ProgPoint> = HashMap::new();
        for (inst_idx, _inst) in block.instructions.iter().enumerate() {
            let inst_u32 = inst_idx as u32;
            let use_point = ProgPoint::inst_start(block_u32, inst_u32);
            let def_point = ProgPoint::inst_end(block_u32, inst_u32);
            if let Some(slot) = inst_ops.get(global_inst) {
                for bind in slot.iter().filter(|b| b.role != OperandRole::Def) {
                    let xreg = bind.vreg;
                    if !block_defs[block_idx].contains(&xreg) {
                        block_uses[block_idx].insert(xreg);
                    }
                    let interval = intervals
                        .entry(xreg)
                        .or_insert_with(|| LiveInterval::new(xreg, xreg.class()));
                    interval.add_use(use_point);
                    block_last[block_idx].insert(xreg, use_point);
                    interval.cover(use_point);
                    if let Some(&dp) = block_first_def.get(&xreg) {
                        interval.cover_range(dp, use_point);
                    }
                }
                for bind in slot.iter().filter(|b| b.role == OperandRole::Def) {
                    let xreg = bind.vreg;
                    block_defs[block_idx].insert(xreg);
                    let interval = intervals
                        .entry(xreg)
                        .or_insert_with(|| LiveInterval::new(xreg, xreg.class()));
                    interval.add_def(def_point);
                    block_last[block_idx].insert(xreg, def_point);
                    block_last_def[block_idx].insert(xreg, def_point);
                    interval.cover(def_point);
                    block_first_def.entry(xreg).or_insert(def_point);
                }
            }
            global_inst += 1;
        }
    }

    let func_start = ProgPoint::new(0, 0);
    for &param_xreg in param_xregs {
        if let Some(interval) = intervals.get_mut(&param_xreg) {
            interval.cover(func_start);
        }
    }

    let mut block_succs: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
    for (block_idx, block) in blocks.iter().enumerate() {
        for inst in &block.instructions {
            if inst.is_branch() {
                for target_ir in inst.branch_targets().iter() {
                    if let Some(&target_idx) = ir_block_to_vblock.get(*target_ir) {
                        block_succs[block_idx].push(target_idx);
                    }
                }
            }
        }
        let falls_through = match block.instructions.last() {
            None => true,
            Some(last) => !last.is_unconditional_branch(),
        };
        if falls_through && !block.is_return_block && block_idx + 1 < num_blocks {
            block_succs[block_idx].push(block_idx + 1);
        }
        block_succs[block_idx].sort();
        block_succs[block_idx].dedup();
    }

    let mut live_in: Vec<HashSet<XReg>> = vec![HashSet::new(); num_blocks];
    let mut live_out: Vec<HashSet<XReg>> = vec![HashSet::new(); num_blocks];
    loop {
        let mut changed = false;
        for block_idx in (0..num_blocks).rev() {
            let mut new_out: HashSet<XReg> = HashSet::new();
            for &succ in &block_succs[block_idx] {
                new_out.extend(&live_in[succ]);
            }
            if new_out != live_out[block_idx] {
                changed = true;
                live_out[block_idx] = new_out;
            }
            let mut new_in = block_uses[block_idx].clone();
            for vreg in live_out[block_idx].difference(&block_defs[block_idx]) {
                new_in.insert(*vreg);
            }
            if new_in != live_in[block_idx] {
                changed = true;
                live_in[block_idx] = new_in;
            }
        }
        if !changed {
            break;
        }
    }

    for (vreg, interval) in intervals.iter_mut() {
        for block_idx in 0..num_blocks {
            let block_u32 = block_idx as u32;
            let last_inst = blocks[block_idx].instructions.len().saturating_sub(1) as u32;
            let block_start = ProgPoint::new(block_u32, 0);
            let block_end = ProgPoint::inst_end(block_u32, last_inst);
            let in_block = live_in[block_idx].contains(vreg);
            let out_block = live_out[block_idx].contains(vreg);
            if in_block && out_block {
                interval.cover_range(block_start, block_end);
            } else if in_block {
                if let Some(&last) = block_last[block_idx].get(vreg) {
                    interval.cover_range(block_start, last);
                } else {
                    interval.cover_range(block_start, block_end);
                }
            } else if out_block {
                if let Some(&last_def) = block_last_def[block_idx].get(vreg) {
                    interval.cover_range(last_def, block_end);
                } else {
                    interval.cover_range(block_start, block_end);
                }
            }
        }
    }

    intervals
}

// ============================================================
// 随机 CFG 生成
// ============================================================

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TestInst {
    branch: bool,
    uncond: bool,
    target: Option<Block>,
}

impl MachineInst for TestInst {
    fn operands(&self) -> SmallVec<[crate::machine::inst::InstOperand; 4]> {
        SmallVec::new()
    }

    fn is_branch(&self) -> bool {
        self.branch
    }

    fn branch_targets(&self) -> SmallVec<[Block; 2]> {
        match self.target {
            Some(block) => smallvec::smallvec![block],
            None => SmallVec::new(),
        }
    }

    fn is_unconditional_branch(&self) -> bool {
        self.uncond
    }

    fn is_call(&self) -> bool {
        false
    }

    fn is_ret(&self) -> bool {
        false
    }
}

/// 与生产代码同源地取整数寄存器类（守卫禁止宿主/测试代码写死 `RegClass::GPR(..)`）。
fn gpr() -> RegClass {
    RegClass::from_type_id(TypeId::I64)
}

/// 生成一个确定的随机 CFG：块数/块内指令数/分支目标/use-def 绑定都来自种子。
fn random_case(
    seed: u64,
) -> (
    crate::VCode<TestInst>,
    Vec<SmallVec<[OperandBind; 2]>>,
    Vec<XReg>,
) {
    let mut rng = Rng::new(seed);
    let num_blocks = 1 + rng.below(6) as usize;
    let num_values = 1 + rng.below(8) as usize;
    let values: Vec<XReg> = (0..num_values)
        .map(|i| XReg::new(512 + i as u32, gpr()))
        .collect();

    let mut vcode: crate::VCode<TestInst> = crate::VCode::new();
    let blocks: Vec<_> = (0..num_blocks)
        .map(|i| vcode.create_block(Block::new(i as u32)))
        .collect();
    let mut inst_ops: Vec<SmallVec<[OperandBind; 2]>> = Vec::new();
    for block in &blocks {
        vcode.switch_to_block(*block);
        let num_insts = rng.below(5) as usize;
        for _ in 0..num_insts {
            let branch = rng.below(4) == 0;
            let uncond = branch && rng.below(2) == 0;
            let target = branch.then(|| Block::new(rng.below(num_blocks as u64) as u32));
            vcode.push_inst(TestInst {
                branch,
                uncond,
                target,
            });
            let mut slot: SmallVec<[OperandBind; 2]> = SmallVec::new();
            for field in 0..rng.below(4) {
                let value = values[rng.below(num_values as u64) as usize];
                let role = if rng.below(2) == 0 {
                    OperandRole::Use
                } else {
                    OperandRole::Def
                };
                slot.push(OperandBind {
                    vreg: value,
                    field: field as u8,
                    role,
                    class: Some(gpr()),
                });
            }
            inst_ops.push(slot);
        }
    }

    let param_count = rng.below(3) as usize;
    let params = (0..param_count)
        .map(|_| values[rng.below(num_values as u64) as usize])
        .collect();
    (vcode, inst_ops, params)
}

type Snapshot = std::collections::BTreeMap<u32, (Vec<(u64, u64)>, Vec<u64>, Vec<u64>)>;

fn snapshot(intervals: &HashMap<XReg, LiveInterval>) -> Snapshot {
    intervals
        .iter()
        .map(|(vreg, interval)| {
            (
                vreg.index(),
                (
                    interval
                        .segments
                        .iter()
                        .map(|segment| (segment.start.raw(), segment.end.raw()))
                        .collect(),
                    interval.uses.iter().map(|point| point.raw()).collect(),
                    interval.defs.iter().map(|point| point.raw()).collect(),
                ),
            )
        })
        .collect()
}

#[test]
fn dense_liveness_matches_reference_on_random_cfgs() {
    for seed in 0..400u64 {
        let (vcode, inst_ops, params) = random_case(seed);
        let dense =
            compute_live_intervals(&vcode, &inst_ops, &params, "random", &Default::default());
        let reference = reference_live_intervals(&vcode, &inst_ops, &params);
        assert_eq!(
            snapshot(&dense),
            snapshot(&reference),
            "seed {seed}: 稠密 liveness 与参考实现不一致"
        );
    }
}

// ============================================================
// 分配器确定性（覆盖 spill / eviction 路径）
// ============================================================

fn pressure_case() -> (crate::VCode<TestInst>, Vec<SmallVec<[OperandBind; 2]>>) {
    let mut vcode: crate::VCode<TestInst> = crate::VCode::new();
    let block = vcode.create_block(Block::new(0));
    vcode.switch_to_block(block);
    let mut inst_ops: Vec<SmallVec<[OperandBind; 2]>> = Vec::new();
    let values: Vec<XReg> = (0..8).map(|i| XReg::new(512 + i, gpr())).collect();
    let inst = |field: u8, value: XReg, role: OperandRole| {
        smallvec::smallvec![OperandBind {
            vreg: value,
            field,
            role,
            class: Some(gpr()),
        }]
    };
    // 先全部定义（同时活着），再逐个使用 ⇒ 两个寄存器必然溢出。
    for &value in &values {
        vcode.push_inst(TestInst {
            branch: false,
            uncond: false,
            target: None,
        });
        inst_ops.push(inst(0, value, OperandRole::Def));
    }
    for &value in &values {
        vcode.push_inst(TestInst {
            branch: false,
            uncond: false,
            target: None,
        });
        inst_ops.push(inst(0, value, OperandRole::Use));
    }
    (vcode, inst_ops)
}

fn pressure_config() -> crate::pipeline::alloc_config::RegAllocConfig {
    let mut config = crate::pipeline::alloc_config::RegAllocConfig::new(2, 0, 30, None);
    config.scratch_regs = std::sync::Arc::new(vec![PReg::new(9, gpr())]);
    config
}

#[test]
fn allocator_is_deterministic_under_spill_pressure() {
    let (vcode, inst_ops) = pressure_case();
    let allocator = crate::pipeline::regalloc_bt::BacktrackingAllocator::new();
    let first = allocator
        .allocate(&vcode, &pressure_config(), &inst_ops, &[])
        .expect("第一次分配");
    let second = allocator
        .allocate(&vcode, &pressure_config(), &inst_ops, &[])
        .expect("第二次分配");
    assert_eq!(first.assignments, second.assignments);
    assert_eq!(first.spill_slots, second.spill_slots);
    assert_eq!(first.edits, second.edits);
    assert_eq!(first.peak_live, second.peak_live);
    assert_eq!(
        first.frame_info.spill_area_size,
        second.frame_info.spill_area_size
    );
    assert!(
        first.spill_slots.iter().flatten().next().is_some(),
        "高压力用例必须真的产生溢出槽（否则没有覆盖 spill 路径）"
    );
}
