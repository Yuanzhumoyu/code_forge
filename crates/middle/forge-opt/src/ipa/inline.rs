//! 函数内联 pass。
//!
//! 将小函数内联到调用点，消除调用开销，
//! 并为后续优化（常量折叠、复制传播）创造更多机会。
//!
//! # 内联条件
//!
//! - 被调用函数只有一个基本块（简单函数）
//! - 被调用函数的指令数不超过阈值（默认 20）
//! - 被调用函数不是递归的（不调用自身）
//! - 调用结果个数与被调方返回个数一致（ScalarPair/胖指针是两个结果）
//! - 克隆体的每个操作数与返回值都能映射到"实参 ∪ 新结果"（否则拒绝，
//!   不能回退到被调方的 Value 编号）
//! - 尊重 `#[inline(always)]` / `#[inline(never)]` 属性
//! - 调用点在循环中时按 3x 计成本（少一次调用，惩罚过高会让小闭包进不来）
//!
//! # 算法 (v2 IR)
//!
//! 1. 找到符合条件的 Call 指令
//! 2. 在被调用函数的指令创建新的 caller value/instruction
//! 3. 将被调用函数的返回结果映射到 Call 的结果
//! 4. 移除 Call 指令 (标记 Nop)

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 函数内联 pass。
///
/// 函数表是**只读**的：`Arc` 让同一次编译的多个函数任务共享同一张表，
/// 不再为每个函数克隆整份 IR（调用方构建一次、所有调用者复用）。
pub struct InlinePass {
    functions: Arc<HashMap<FuncRef, Function>>,
    threshold: usize,
    max_depth: usize,
}

impl InlinePass {
    pub fn new(functions: HashMap<FuncRef, Function>) -> Self {
        Self::new_shared(Arc::new(functions))
    }

    /// 共享函数表构造：`Arc` 只在调用者之间传递所有权，pass 本身不改表。
    pub fn new_shared(functions: Arc<HashMap<FuncRef, Function>>) -> Self {
        Self {
            functions,
            threshold: 20,
            max_depth: 8,
        }
    }

    pub fn set_threshold(&mut self, threshold: usize) {
        self.threshold = threshold;
    }

    pub fn with_threshold(&mut self, threshold: usize) -> &mut Self {
        self.threshold = threshold;
        self
    }

    pub fn threshold(&self) -> usize {
        self.threshold
    }

    pub fn set_max_depth(&mut self, depth: usize) {
        self.max_depth = depth;
    }
}

impl OptimizationPass for InlinePass {
    fn name(&self) -> &'static str {
        "inline"
    }
    fn description(&self) -> &'static str {
        "Inlines small function bodies into call sites with cost-aware heuristics"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        inline_calls(func, &self.functions, self.threshold, self.max_depth)
    }
}

/// 被调方的**直线块链**：入口块沿“唯一后继 `jmp`、目标只有本块一个前驱、
/// 边实参与目标块参数一一对应”一路走到 `ret`。链上允许任意普通指令（含调用），
/// 但不接受分支或多前驱——这类被调方可以整体铺到调用点。
///
/// rustc 的 MIR 常把“调用 + 返回”降成两块；mem2reg 还会给链上的返回块加
/// 块参数。没有这条路径它们就永远进不了内联（2026-12-13/14 实测）。
fn linear_chain(callee: &Function) -> Option<(Vec<Block>, SmallVec<[Value; 2]>)> {
    let entry = callee.entry_block?;
    let preds = callee.predecessors();
    let mut chain: Vec<Block> = Vec::new();
    let mut seen: HashSet<Block> = HashSet::new();
    let mut block = entry;
    loop {
        if !seen.insert(block) {
            return None;
        }
        chain.push(block);
        match callee.dfg.term_kind(block)? {
            TermKind::Return => {
                let values = callee.dfg.term_return_values(block)?;
                return Some((chain, values.iter().copied().collect()));
            }
            TermKind::Jump => {
                let (target, args) = callee.dfg.term_jump(block)?;
                let incoming = preds.get(target)?;
                if incoming.len() != 1 || incoming[0] != block {
                    return None;
                }
                if callee.dfg.block(target).param_values.len() != args.len() {
                    return None;
                }
                block = target;
            }
            _ => return None,
        }
    }
}

/// 该函数是否为直线块链形态（可整体铺到调用点）。后端在降级被调方副本后、
/// 跑预优化前用它过滤，避免为不可内联的多块函数白跑管线。
pub fn is_linear_callee(func: &Function) -> bool {
    linear_chain(func).is_some()
}

/// 该函数能否被内联（直线块链，或可克隆的小型 CFG）。
pub fn is_inlinable_callee(func: &Function) -> bool {
    linear_chain(func).is_some() || cfg_blocks(func).is_some()
}

/// 可克隆的被调方 CFG：从入口可达的块（**RPO 序**，支配者在被支配者之前）。
///
/// 拒绝：含 `Invoke`/内联汇编/`AsmBr`/`StackAddr` 的被调方（栈地址属于被调方
/// 帧，克隆进调用者会别名调用者帧）、`Switch`/`Resume` 终结符、以及带实参
/// 回到入口块的边（入口克隆没有块参数）。至少有一个 `Return`。
fn cfg_blocks(callee: &Function) -> Option<Vec<Block>> {
    let entry = callee.entry_block?;
    // 迭代 DFS 求后序；已入栈/已完成的块不重复入栈（回边自然终止）。
    let mut seen: HashSet<Block> = HashSet::new();
    let mut post: Vec<Block> = Vec::new();
    let mut stack: Vec<(Block, usize)> = vec![(entry, 0)];
    seen.insert(entry);
    while let Some((block, index)) = stack.last_mut() {
        let succs = callee.dfg.block_successors(*block);
        if *index < succs.len() {
            let next = succs[*index];
            *index += 1;
            if seen.insert(next) {
                stack.push((next, 0));
            }
        } else {
            post.push(*block);
            stack.pop();
        }
    }
    let blocks: Vec<Block> = post.into_iter().rev().collect();
    let mut has_return = false;
    for &block in &blocks {
        for &id in &callee.dfg.block(block).inst_order {
            let inst = callee.dfg.inst_data(id);
            if inst.is_tombstone() {
                continue;
            }
            if matches!(
                inst.opcode,
                Opcode::Invoke | Opcode::AsmBr | Opcode::InlineAsm | Opcode::StackAddr
            ) {
                return None;
            }
        }
        match callee.dfg.term_kind(block)? {
            TermKind::Return => has_return = true,
            TermKind::Jump => {
                let (target, args) = callee.dfg.term_jump(block)?;
                if target == entry && !args.is_empty() {
                    return None;
                }
            }
            TermKind::Branch => {
                let (_, yes, yes_args, no, no_args) = callee.dfg.term_branch(block)?;
                if (yes == entry && !yes_args.is_empty()) || (no == entry && !no_args.is_empty()) {
                    return None;
                }
            }
            TermKind::Unreachable => {}
            _ => return None,
        }
    }
    has_return.then_some(blocks)
}

/// 把一个可克隆 CFG 被调方整体内联到 `call_inst` 处。
///
/// 结构：调用点原块在 `call` 前截断，`call` 及其后的指令/终结符移入**续接块**
/// `cont`（块参数 = 调用的各个结果）；调用点原块 `jmp` 到被调方的入口克隆；
/// 被调方每个可达块克隆成新块（非入口块参数按位置映射到新块参数），返回边
/// `jmp cont(返回值)`。返回 `Ok(false)` 表示该调用点不满足条件（保持原样）。
fn clone_cfg_call(
    func: &mut Function,
    call_inst: Inst,
    callee: &Function,
    blocks: &[Block],
    call_operands: &[Value],
    call_results: &[Value],
) -> Result<bool, IrError> {
    let Some(entry) = callee.entry_block else {
        return Ok(false);
    };
    let entry_params: Vec<Value> = callee
        .dfg
        .block(entry)
        .param_values
        .iter()
        .copied()
        .collect();
    if entry_params.len() > call_operands.len() {
        return Ok(false);
    }
    // 所有 Return 的返回值个数必须等于调用结果数。
    let mut ret_arity: Option<usize> = None;
    for &block in blocks {
        if callee.dfg.term_kind(block) == Some(TermKind::Return) {
            let count = callee
                .dfg
                .term_return_values(block)
                .map_or(0, |values| values.len());
            match ret_arity {
                None => ret_arity = Some(count),
                Some(previous) if previous != count => return Ok(false),
                Some(_) => {}
            }
        }
    }
    if ret_arity != Some(call_results.len()) {
        return Ok(false);
    }

    let caller_block = func.dfg.inst_data(call_inst).block;
    let call_loc = func.dfg.inst_data(call_inst).loc.clone();

    // 拆分调用点：call 及其后的指令/终结符进入续接块，并给它加结果参数。
    let cont = func.split_block_before(call_inst);
    let mut cont_params: Vec<Value> = Vec::with_capacity(call_results.len());
    for &result in call_results {
        let ty = func.dfg.value_data(result).ty;
        let index = func.dfg.block(cont).params.len();
        let value = func.dfg.make_value(ty, ValueDef::Param(cont, index as u16));
        func.dfg.block_mut(cont).params.push(ty);
        func.dfg.block_mut(cont).param_values.push(value);
        cont_params.push(value);
    }
    let mut repl: SecondaryMap<Value, Value> = SecondaryMap::new();
    for (old, &new) in call_results.iter().zip(cont_params.iter()) {
        repl.insert(*old, new);
    }
    func.apply_replacements(&repl);
    func.kill_inst(call_inst);

    // 克隆块与参数值：入口块无参数（直接用调用实参），其余块按原参数表建参数。
    let mut block_map: SecondaryMap<Block, Block> = SecondaryMap::new();
    let mut value_map: SecondaryMap<Value, Value> = SecondaryMap::new();
    for (i, &param) in entry_params.iter().enumerate() {
        if let Some(&arg) = call_operands.get(i) {
            value_map.insert(param, arg);
        }
    }
    for &callee_block in blocks {
        if callee_block == entry {
            let (new_block, _) = func.append_block(&[]);
            block_map.insert(callee_block, new_block);
        } else {
            let params: Vec<TypeId> = callee
                .dfg
                .block(callee_block)
                .params
                .iter()
                .copied()
                .collect();
            let (new_block, new_params) = func.append_block(&params);
            let old_params: Vec<Value> = callee
                .dfg
                .block(callee_block)
                .param_values
                .iter()
                .copied()
                .collect();
            for (old, &new) in old_params.iter().zip(new_params.iter()) {
                value_map.insert(*old, new);
            }
            block_map.insert(callee_block, new_block);
        }
    }

    // 按 RPO 克隆指令与终结符（RPO 保证支配者在被支配者之前定义完毕）。
    for &callee_block in blocks {
        let new_block = block_map[callee_block];
        for &inst_id in &callee.dfg.block(callee_block).inst_order {
            let ci = &callee.dfg.inst_data(inst_id);
            if ci.is_tombstone() {
                continue;
            }
            if ci.results.is_empty() && !ci.opcode.has_side_effect() {
                continue;
            }
            let mut new_operands: SmallVec<[Value; 4]> = SmallVec::new();
            for &op in &ci.operands {
                let Some(&mapped) = value_map.get(op) else {
                    return Err(IrError::Internal(format!(
                        "inline: CFG 操作数 {op:?} 无法映射到调用者"
                    )));
                };
                new_operands.push(mapped);
            }
            let mut new_immediates: SmallVec<[Immediate; 4]> = SmallVec::new();
            for imm in &ci.immediates {
                match imm {
                    Immediate::Const(cid) => {
                        let new_cid = func.constants.import(&callee.constants, *cid);
                        new_immediates.push(Immediate::Const(new_cid));
                    }
                    other => new_immediates.push(*other),
                }
            }
            let result_tys: SmallVec<[TypeId; 2]> = ci
                .results
                .iter()
                .map(|&v| callee.dfg.value_data(v).ty)
                .collect();
            let new_inst = func.make_inst_with_meta_and_loc(
                ci.opcode,
                new_block,
                new_operands,
                new_immediates,
                &result_tys,
                ci.flags,
                ci.mem_flags,
                SmallVec::new(),
                call_loc.clone(),
            );
            let cloned = func.dfg.inst_mut(new_inst);
            cloned.param_attrs = ci.param_attrs.clone();
            cloned.fn_attrs = ci.fn_attrs;
            cloned.call = ci.call.clone();
            if let Some(call) = &mut cloned.call
                && call.convention.is_none()
            {
                call.convention = Some(callee.calling_convention.clone());
            }
            let new_results = func.dfg.inst_results(new_inst).to_vec();
            for (old, &new) in ci.results.iter().zip(new_results.iter()) {
                value_map.insert(*old, new);
            }
        }
        let map_values = |values: &[Value]| -> Result<Vec<Value>, IrError> {
            values
                .iter()
                .map(|&value| {
                    value_map.get(value).copied().ok_or_else(|| {
                        IrError::Internal(format!("inline: CFG 值 {value:?} 无法映射到调用者"))
                    })
                })
                .collect()
        };
        match callee.dfg.term_kind(callee_block) {
            Some(TermKind::Return) => {
                let values: Vec<Value> = callee
                    .dfg
                    .term_return_values(callee_block)
                    .map(|values| values.to_vec())
                    .unwrap_or_default();
                let mapped = map_values(&values)?;
                for (value, &param) in mapped.iter().zip(cont_params.iter()) {
                    if func.dfg.value_type(*value) != Some(func.dfg.value_data(param).ty) {
                        return Err(IrError::Internal(
                            "inline: CFG 返回类型与调用结果不一致".into(),
                        ));
                    }
                }
                func.jump(new_block, cont, &mapped);
            }
            Some(TermKind::Jump) => {
                let (target, args) = callee
                    .dfg
                    .term_jump(callee_block)
                    .ok_or_else(|| IrError::Internal("inline: CFG jump 结构异常".into()))?;
                let target = block_map
                    .get(target)
                    .copied()
                    .ok_or_else(|| IrError::Internal("inline: CFG 跳转目标未克隆".into()))?;
                let mapped = map_values(args)?;
                func.jump(new_block, target, &mapped);
            }
            Some(TermKind::Branch) => {
                let (cond, yes, yes_args, no, no_args) = callee
                    .dfg
                    .term_branch(callee_block)
                    .ok_or_else(|| IrError::Internal("inline: CFG branch 结构异常".into()))?;
                let cond = value_map
                    .get(cond)
                    .copied()
                    .ok_or_else(|| IrError::Internal("inline: CFG 分支条件无法映射".into()))?;
                let yes = block_map
                    .get(yes)
                    .copied()
                    .ok_or_else(|| IrError::Internal("inline: CFG 分支目标未克隆".into()))?;
                let no = block_map
                    .get(no)
                    .copied()
                    .ok_or_else(|| IrError::Internal("inline: CFG 分支目标未克隆".into()))?;
                let yes_mapped = map_values(yes_args)?;
                let no_mapped = map_values(no_args)?;
                func.branch(new_block, cond, yes, &yes_mapped, no, &no_mapped);
            }
            Some(TermKind::Unreachable) => func.unreachable(new_block),
            _ => {
                return Err(IrError::Internal("inline: CFG 终结符不受支持".into()));
            }
        }
    }
    let entry_new = block_map
        .get(entry)
        .copied()
        .ok_or_else(|| IrError::Internal("inline: 缺少入口克隆".into()))?;
    func.jump(caller_block, entry_new, []);
    func.invalidate_analysis();
    Ok(true)
}

/// 对单个函数执行内联。
pub fn inline_calls(
    func: &mut Function,
    functions: &HashMap<FuncRef, Function>,
    threshold: usize,
    max_depth: usize,
) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let mut inline_count: usize = 0;

    // 复用 Function 惰性分析缓存（clone 后独立可变，pass 内无借用冲突）
    let loop_forest = func.loop_forest().clone();
    let _predecessors = func.predecessors().clone();

    // We iterate by block index because we may modify inst_order during inlining
    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        if inline_count >= max_depth {
            break;
        }
        let block = Block::new(bi as u32);
        let loop_depth = loop_forest.get_loop_depth(block);

        // Collect call candidates first (can't borrow func mutably while iterating)
        #[allow(clippy::type_complexity)]
        let mut candidates: Vec<(usize, Inst, FuncRef, SmallVec<[Value; 4]>)> = Vec::new();
        {
            let block_data = &func.dfg.block(Block::new(bi as u32));
            for (pos, &inst_id) in block_data.inst_order.iter().enumerate() {
                let inst = &func.dfg.inst_data(inst_id);
                if !matches!(inst.opcode, Opcode::Call) {
                    continue;
                }
                let callee_ref = match inst.immediates.iter().find_map(|i| i.as_func()) {
                    Some(r) => r,
                    None => continue,
                };
                if !can_inline_with_chain(callee_ref, inst, functions, threshold, loop_depth, &[]) {
                    continue;
                }
                // 无结果（void）调用也可以内联（如 `swap_if_less`）：结果个数在
                // 克隆前与被调方返回个数核对（胖指针按 ScalarPair 返回是两个结果）。
                candidates.push((pos, inst_id, callee_ref, inst.operands.clone()));
            }
        }

        // Process candidates in reverse order to keep positions valid
        for (call_pos, call_inst_id, callee_ref, call_operands) in candidates.iter().rev() {
            if inline_count >= max_depth {
                break;
            }
            let callee = match functions.get(callee_ref) {
                Some(f) => f,
                None => continue,
            };
            let Some(callee_entry) = callee.entry_block else {
                continue;
            };
            // 直线块链优先（单块 / “调用块 jmp 返回块”）；否则按可克隆 CFG
            // 内联（带分支的小型被调方，如排序网络里的 `swap_if_less`）。
            let Some((callee_blocks, callee_ret_vals)) = linear_chain(callee) else {
                let Some(blocks) = cfg_blocks(callee) else {
                    continue;
                };
                let call_results: SmallVec<[Value; 2]> = func
                    .dfg
                    .inst_results(*call_inst_id)
                    .iter()
                    .copied()
                    .collect();
                if clone_cfg_call(
                    func,
                    *call_inst_id,
                    callee,
                    &blocks,
                    call_operands,
                    &call_results,
                )? {
                    inline_count += 1;
                    result.instructions_removed += 1;
                    result.changed = true;
                }
                continue;
            };

            // Map callee entry params → call operands
            let callee_param_vals: Vec<Value> = callee
                .dfg
                .block(callee_entry)
                .param_values
                .iter()
                .copied()
                .collect();
            // 被调方参数多于实参 ⇒ 有参数没有映射，克隆体会引用被调方的原始
            // Value 编号（在调用者里指向别的值）。宁可漏一次内联，也不能错编。
            if callee_param_vals.len() > call_operands.len() {
                continue;
            }

            let mut value_map: SecondaryMap<Value, Value> = SecondaryMap::new();
            for (i, &pval) in callee_param_vals.iter().enumerate() {
                if let Some(&arg) = call_operands.get(i) {
                    value_map.insert(pval, arg);
                }
            }
            // 结果个数必须与被调方返回个数一致：胖指针/ScalarPair 返回是两个
            // 结果，只替换第一个会留下悬空值（调用被删后它变 VOID）。
            let call_results: SmallVec<[Value; 2]> = func
                .dfg
                .inst_results(*call_inst_id)
                .iter()
                .copied()
                .collect();
            if call_results.len() != callee_ret_vals.len() {
                continue;
            }

            // **先证明可完全映射**：每个要克隆的操作数与返回值都必须来自
            // "入口参数 ∪ 已克隆指令的结果"。否则克隆体会引用被调方自己的
            // Value 编号——在调用者里是未定义或另一个值（2026-12-13 在
            // `memchr` 的 `<&T as AsRef<U>>::as_ref` 上实测到这种无效 IR）。
            {
                let mut known: std::collections::HashSet<Value> =
                    callee_param_vals.iter().copied().collect();
                for &chain_block in &callee_blocks {
                    for &id in &callee.dfg.block(chain_block).inst_order {
                        let ci = callee.dfg.inst_data(id);
                        if ci.is_tombstone()
                            || (ci.results.is_empty() && !ci.opcode.has_side_effect())
                        {
                            continue;
                        }
                        if ci.operands.iter().any(|op| !known.contains(op)) {
                            known.clear();
                            break;
                        }
                        known.extend(ci.results.iter().copied());
                    }
                    if known.is_empty() {
                        break;
                    }
                    if let Some((target, args)) = callee.dfg.term_jump(chain_block) {
                        if args.iter().any(|arg| !known.contains(arg)) {
                            known.clear();
                            break;
                        }
                        known.extend(callee.dfg.block(target).param_values.iter().copied());
                    }
                }
                let fully_mapped =
                    !known.is_empty() && callee_ret_vals.iter().all(|ret| known.contains(ret));
                if !fully_mapped {
                    continue;
                }
            }

            // 克隆指令统一使用调用点的源码位置（被调方的 loc/metadata 是
            // 其函数内下标，跨函数无效）。
            let call_loc = func.dfg.inst_data(*call_inst_id).loc.clone();

            // Clone instructions from callee → caller
            let mut new_inst_count = 0usize;

            for &chain_block in &callee_blocks {
                for &callee_inst_id in &callee.dfg.block(chain_block).inst_order {
                    let ci = &callee.dfg.inst_data(callee_inst_id);

                    // Skip terminators and Nops in callee body
                    if ci.is_tombstone() {
                        continue;
                    }
                    if ci.results.is_empty() && !ci.opcode.has_side_effect() {
                        continue;
                    }

                    // Remap operands（上面的可映射性检查已证明必然命中；落空即
                    // 说明检查有缺口——宁可报错，也不能把被调方编号当调用者值用）
                    let mut new_operands: SmallVec<[Value; 4]> = SmallVec::new();
                    for &op in &ci.operands {
                        let Some(&mapped) = value_map.get(op) else {
                            return Err(IrError::Internal(format!(
                                "inline: 操作数 {op:?} 无法映射到调用者"
                            )));
                        };
                        new_operands.push(mapped);
                    }

                    // Remap constants（callee 池 → caller 池：按 tag 全池重建，
                    // 不再只 resolve_big 后 fallback 原 cid——那会跨函数用错池）
                    let mut new_immediates: SmallVec<[Immediate; 4]> = SmallVec::new();
                    for imm in &ci.immediates {
                        match imm {
                            Immediate::Const(cid) => {
                                let new_cid = func.constants.import(&callee.constants, *cid);
                                new_immediates.push(Immediate::Const(new_cid));
                            }
                            other => new_immediates.push(*other),
                        }
                    }

                    // Determine result types
                    let result_tys: SmallVec<[TypeId; 2]> = ci
                        .results
                        .iter()
                        .map(|&v| callee.dfg.value_data(v).ty)
                        .collect();

                    // Create new instruction in caller：保留 flags/mem_flags；
                    // **不搬运 metadata 与 loc**——两者都是被调方函数内的下标
                    //（`MetadataStore`/source scope 表），跨函数直接复制会让调用者
                    // 的调试构建报"scope outside its function"。内联代码统一归属
                    // 调用点位置（与 LLVM 无 inline-DIE 时的行表行为一致）。
                    let new_inst = func.make_inst_with_meta_and_loc(
                        ci.opcode,
                        block,
                        new_operands,
                        new_immediates,
                        &result_tys,
                        ci.flags,
                        ci.mem_flags,
                        SmallVec::new(),
                        call_loc.clone(),
                    );
                    let cloned = func.dfg.inst_mut(new_inst);
                    cloned.param_attrs = ci.param_attrs.clone();
                    cloned.fn_attrs = ci.fn_attrs;
                    cloned.call = ci.call.clone();
                    if let Some(call) = &mut cloned.call {
                        // 继承约定相对于原函数，移入另一个 caller 后必须固定其原含义。
                        if call.convention.is_none() {
                            call.convention = Some(callee.calling_convention.clone());
                        }
                    }
                    // Map old callee results → new caller values
                    let new_results = func.dfg.inst_results(new_inst).to_vec();
                    for (old_val, &new_val) in ci.results.iter().zip(new_results.iter()) {
                        value_map.insert(*old_val, new_val);
                    }
                    new_inst_count += 1;
                }
                // 边参数：jmp 实参 → 目标块参数（mem2reg 会给链上的返回块加参数）
                if let Some((target, args)) = callee.dfg.term_jump(chain_block) {
                    let params: Vec<Value> = callee
                        .dfg
                        .block(target)
                        .param_values
                        .iter()
                        .copied()
                        .collect();
                    for (param, arg) in params.iter().zip(args.iter()) {
                        let Some(&mapped) = value_map.get(*arg) else {
                            return Err(IrError::Internal(format!(
                                "inline: 边实参 {arg:?} 无法映射到调用者"
                            )));
                        };
                        value_map.insert(*param, mapped);
                    }
                }
            }

            // Map return values → call results（逐个结果一一对应）
            //
            // **全量替换**（指令操作数 + 终结符）：call 的结果值常被 `ret`/`br`
            // 的实参直接使用，而 `replace_all_uses` 只覆盖指令操作数（终结符
            // 用值不在 use-lists 中）。漏掉终结符后，紧接着的 `kill_inst` 会把
            // 结果值 VOID 化，调用方的 `ret` 就返回一个 VOID 值
            // —— 2026-09-14 严格校验实测的 `ReturnValueTypeMismatch
            // { expected: I32, found: VOID }`（这是真实错码，不只是簿记问题）。
            let mut repl: SecondaryMap<Value, Value> = SecondaryMap::new();
            for (call_value, ret_value) in call_results.iter().zip(callee_ret_vals.iter()) {
                let Some(&mapped) = value_map.get(*ret_value) else {
                    return Err(IrError::Internal(format!(
                        "inline: 返回值 {ret_value:?} 无法映射到调用者"
                    )));
                };
                repl.insert(*call_value, mapped);
            }
            func.apply_replacements(&repl);

            // Move the new instructions from end of inst_order to before the call
            if new_inst_count > 0 {
                // 统一重组 API：末尾 new_inst_count 条移到 call 之前
                let insert_pos = *call_pos;
                func.dfg.move_insts_to(block, insert_pos, new_inst_count);

                // Remove the Call instruction (now shifted by new_inst_count)
                let call_shifted_pos = insert_pos + new_inst_count;
                let call_id = func.dfg.block(Block::new(bi as u32)).inst_order[call_shifted_pos];
                func.kill_inst(call_id);
            } else {
                // Just remove the call
                func.kill_inst(*call_inst_id);
            }

            inline_count += 1;
            result.instructions_removed += 1;
            result.changed = true;
        }
    }

    Ok(result)
}

/// 内联成本评估结果。
#[derive(Debug, Clone)]
pub struct InlineCost {
    pub static_cost: usize,
    pub loop_penalty: usize,
    pub cost: usize,
    pub benefit: usize,
    pub should_inline: bool,
}

/// 评估内联指定调用的成本和收益。
pub fn evaluate_inline_cost(
    callee: FuncRef,
    call_inst: &Instruction,
    functions: &HashMap<FuncRef, Function>,
    threshold: usize,
    loop_depth: u32,
) -> InlineCost {
    let func = match functions.get(&callee) {
        Some(f) => f,
        None => {
            return InlineCost {
                static_cost: 0,
                loop_penalty: 0,
                cost: 0,
                benefit: 0,
                should_inline: false,
            };
        }
    };

    // #[inline(always)] — 无视成本
    if func.attributes.contains(FunctionAttributes::INLINE_ALWAYS) {
        return InlineCost {
            static_cost: 1,
            loop_penalty: 0,
            cost: 1,
            benefit: 100,
            should_inline: true,
        };
    }
    // #[inline(never)] — 永不内联
    if func.attributes.contains(FunctionAttributes::INLINE_NEVER) {
        return InlineCost {
            static_cost: usize::MAX,
            loop_penalty: 0,
            cost: usize::MAX,
            benefit: 0,
            should_inline: false,
        };
    }

    // 可内联形态：直线块链，或可克隆的小型 CFG（带分支被调方）。
    let blocks: Vec<Block> = if let Some((chain, _)) = linear_chain(func) {
        chain
    } else if let Some(blocks) = cfg_blocks(func) {
        blocks
    } else {
        return InlineCost {
            static_cost: 0,
            loop_penalty: 0,
            cost: 0,
            benefit: 0,
            should_inline: false,
        };
    };

    // 检查自递归（任一可达块里的调用指向被调方自己）
    for &chain_block in &blocks {
        for &inst_id in &func.dfg.block(chain_block).inst_order {
            let inst = &func.dfg.inst_data(inst_id);
            if matches!(inst.opcode, Opcode::Call)
                && let Some(inner_ref) = inst.immediates.iter().find_map(|i| i.as_func())
                && inner_ref == callee
            {
                return InlineCost {
                    static_cost: usize::MAX,
                    loop_penalty: 0,
                    cost: usize::MAX,
                    benefit: 0,
                    should_inline: false,
                };
            }
        }
    }

    let static_cost: usize = blocks
        .iter()
        .map(|block| func.dfg.block(*block).inst_order.len())
        .sum();

    // 收益估算：常量参数可折叠
    let const_param_count = call_inst.operands.len(); // heuristic: all operands may enable folding
    let fold_benefit = const_param_count; // 1 point per operand
    let call_benefit = 1; // eliminating call/return overhead
    let benefit = fold_benefit + call_benefit;

    // 循环惩罚：循环里的调用点消除每轮都省一次调用，代价按 3× 计（旧的 10×
    // 把小闭包也算成“大函数”，热循环里的闭包永远进不来）。3× 下 `threshold`
    // 实际表达“循环内最多约 threshold/3 条指令”。
    let loop_multiplier: usize = if loop_depth > 0 { 3 } else { 1 };
    let loop_penalty = static_cost * (loop_multiplier - 1);
    let effective_cost = static_cost * loop_multiplier;

    let should_inline = effective_cost.saturating_sub(benefit) <= threshold;

    InlineCost {
        static_cost,
        loop_penalty,
        cost: effective_cost,
        benefit,
        should_inline,
    }
}

/// 检查是否应该内联，同时检测调用链递归。
fn can_inline_with_chain(
    callee: FuncRef,
    call_inst: &Instruction,
    functions: &HashMap<FuncRef, Function>,
    threshold: usize,
    loop_depth: u32,
    call_chain: &[FuncRef],
) -> bool {
    if call_chain.contains(&callee) {
        return false;
    }
    evaluate_inline_cost(callee, call_inst, functions, threshold, loop_depth).should_inline
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构建一个简单的被调用函数：fn add_one(x: i32) -> i32 { x + 1 }
    fn build_add_one() -> Function {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("add_one", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let one = b.constant(1i32);
        let sum = b.iadd(params[0], one);
        b.ret(&[sum]);
        b.finish().expect("build")
    }

    #[test]
    fn inline_simple_call() {
        let callee = build_add_one();
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        // caller: fn test() -> i32 { add_one(41) }
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c41 = b.constant(41i32);
        let ret = b.call(FuncRef::new(0), &[c41], &[TypeId::I32]);
        b.ret(&[ret[0]]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed);

        // After inlining, the Call should be replaced with Nop
        let has_call = caller
            .dfg
            .block(Block::new(0))
            .inst_order
            .iter()
            .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call));
        assert!(!has_call, "Call should be inlined");
    }

    #[test]
    fn inline_respects_threshold() {
        // Build a large callee (more than 5 instructions)
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("big_fn", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let x = params[0];
        let v1 = b.iadd(x, x);
        let v2 = b.imul(v1, v1);
        let v3 = b.isub(v2, x);
        let v4 = b.bor(v3, v1);
        let v5 = b.bxor(v4, v2);
        b.ret(&[v5]);
        let callee = b.finish().expect("build");
        let callee_size = callee.dfg.block(Block::new(0)).inst_order.len();
        assert!(
            callee_size >= 5,
            "callee should have at least 5 instructions"
        );

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b2 = FunctionBuilder::new("test", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let c = b2.constant(5i32);
        let ret = b2.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b2.ret(&[ret[0]]);
        let mut caller = b2.finish().expect("build");

        // Build a fresh callee for the threshold test
        let sig3 = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b3 = FunctionBuilder::new("big_fn2", TypeContext::new(), sig3);
        let (entry3, params3) = b3.create_block_with_params(&[(TypeId::I32, "x")]);
        b3.switch_to_block(entry3);
        let x3 = params3[0];
        let v1_2 = b3.iadd(x3, x3);
        let v2_2 = b3.imul(v1_2, v1_2);
        let v3_2 = b3.isub(v2_2, x3);
        let v4_2 = b3.bor(v3_2, v1_2);
        let v5_2 = b3.bxor(v4_2, v2_2);
        b3.ret(&[v5_2]);
        let callee2 = b3.finish().expect("build");

        let mut funcs2 = HashMap::new();
        funcs2.insert(FuncRef::new(0), callee2);

        let mut low_pass = InlinePass::new(funcs2);
        low_pass.set_threshold(2);
        let r = low_pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "Should not inline above threshold");
    }

    #[test]
    fn inline_maps_return_value() {
        let callee = build_add_one();
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        // caller uses the return value in further computation
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c = b.constant(10i32);
        let ret = b.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        let doubled = b.iadd(ret[0], ret[0]);
        b.ret(&[doubled]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed);
    }

    #[test]
    fn inline_no_change_for_external() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c = b.constant(1i32);
        let ret = b.call(FuncRef::new(99), &[c], &[TypeId::I32]); // not in table
        b.ret(&[ret[0]]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(HashMap::new());
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed);
    }

    #[test]
    fn inline_always_attribute_forces_inline() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("always_fn", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let x = params[0];
        let v1 = callee_builder.iadd(x, x);
        let v2 = callee_builder.imul(v1, v1);
        let v3 = callee_builder.isub(v2, x);
        let v4 = callee_builder.bor(v3, v1);
        let v5 = callee_builder.bxor(v4, v2);
        let v6 = callee_builder.iadd(v5, v5);
        let v7 = callee_builder.imul(v6, v6);
        callee_builder.ret(&[v7]);
        let mut callee = callee_builder.finish().expect("build");
        callee.attributes.set(FunctionAttributes::INLINE_ALWAYS);

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b2 = FunctionBuilder::new("test", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let c = b2.constant(5i32);
        let ret = b2.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b2.ret(&[ret[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "Should inline with #[inline(always)]");
    }

    #[test]
    fn inline_never_attribute_prevents_inline() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("never_fn", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let one = callee_builder.constant(1i32);
        let result = callee_builder.iadd(params[0], one);
        callee_builder.ret(&[result]);
        let mut callee = callee_builder.finish().expect("build");
        callee.attributes.set(FunctionAttributes::INLINE_NEVER);

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b2 = FunctionBuilder::new("test", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let c = b2.constant(5i32);
        let ret = b2.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b2.ret(&[ret[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "Should NOT inline with #[inline(never)]");
    }

    #[test]
    fn inline_with_threshold_builder() {
        let callee = build_add_one();
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c = b.constant(41i32);
        let ret = b.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b.ret(&[ret[0]]);
        let mut caller = b.finish().expect("build");

        let mut pass = InlinePass::new(funcs);
        pass.with_threshold(5);
        assert_eq!(pass.threshold(), 5);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "Should inline when threshold is sufficient");
    }

    #[test]
    fn inline_loop_penalty_applies() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("loop_fn", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let x = params[0];
        let v1 = callee_builder.iadd(x, x);
        let v2 = callee_builder.imul(v1, v1);
        callee_builder.ret(&[v2]);
        let callee = callee_builder.finish().expect("build");

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("loop_caller", TypeContext::new(), sig2);
        let entry_blk = b.create_block();
        let body_blk = b.create_block();
        let exit_blk = b.create_block();

        b.switch_to_block(entry_blk);
        let iv = b.constant(0i32);
        b.jump(body_blk, &[]);

        b.switch_to_block(body_blk);
        let c10 = b.constant(10i32);
        let cmp = b.icmp(IntCC::Slt, iv, c10);
        let c5 = b.constant(5i32);
        let _call_res = b.call(FuncRef::new(0), &[c5], &[TypeId::I32]); // call inside loop!
        let inc = b.constant(1i32);
        let _next = b.iadd(iv, inc);
        b.branch(cmp, body_blk, &[], exit_blk, &[]);

        b.switch_to_block(exit_blk);
        b.ret(&[iv]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        // With loop penalty (10x), the callee cost is 2*10=20 which may exceed threshold
        // The key test: shouldn't crash.
        let _ = r;
    }

    #[test]
    fn inline_recursion_detection() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("recurse", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let ret = callee_builder.call(FuncRef::new(0), &[params[0]], &[TypeId::I32]);
        callee_builder.ret(&[ret[0]]);
        let callee = callee_builder.finish().expect("build");

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("caller", TypeContext::new(), sig2);
        let entry2 = b.create_block();
        b.switch_to_block(entry2);
        let c = b.constant(1i32);
        let ret = b.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b.ret(&[ret[0]]);
        let mut caller = b.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "Recursive function should not be inlined");
    }

    /// 胖指针/ScalarPair 返回是**两个**调用结果：两个都要替换，否则第二个
    /// 结果在调用删除后变成未定义值（`memchr` 的 `AsRef::as_ref` 实测）。
    #[test]
    fn inline_replaces_every_call_result() {
        let sig = FunctionSignature::new(&[], &[TypeId::I64, TypeId::I64]);
        let mut b = FunctionBuilder::new("pair", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let a = b.constant(3i64);
        let c = b.constant(4i64);
        b.ret(&[a, c]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("sum_pair", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let results = b2.call(FuncRef::new(0), &[], &[TypeId::I64, TypeId::I64]);
        let sum = b2.iadd(results[0], results[1]);
        b2.ret(&[sum]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "two-result call should inline");
        let still_calls = caller
            .dfg
            .block(Block::new(0))
            .inst_order
            .iter()
            .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call));
        assert!(!still_calls, "call should be removed");
        Verifier::with_ctx(caller.types.clone())
            .verify(&caller)
            .expect("inlined body must be valid IR");
    }

    /// rustc 常见的“调用块 jmp 返回块”两块形态：直线链必须能整体铺进调用点。
    #[test]
    fn inline_two_block_linear_callee() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("two_block", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "x")]);
        let next = b.create_block();
        b.switch_to_block(entry);
        let one = b.constant(1i64);
        let sum = b.iadd(params[0], one);
        b.jump(next, &[]);
        b.switch_to_block(next);
        b.ret(&[sum]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("caller", TypeContext::new(), sig2);
        let (entry2, params2) = b2.create_block_with_params(&[(TypeId::I64, "x")]);
        b2.switch_to_block(entry2);
        let result = b2.call(FuncRef::new(0), &[params2[0]], &[TypeId::I64]);
        b2.ret(&[result[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "two-block linear callee should inline");
        assert!(
            !caller
                .dfg
                .block(Block::new(0))
                .inst_order
                .iter()
                .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call)),
            "call should be removed"
        );
        Verifier::with_ctx(caller.types.clone())
            .verify(&caller)
            .expect("inlined body must be valid IR");
    }

    /// mem2reg 会给链上的返回块加参数：边实参必须映射到目标块参数。
    #[test]
    fn inline_two_block_callee_with_edge_parameter() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("edge_param", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "x")]);
        let (next, next_params) = b.create_block_with_params(&[(TypeId::I64, "y")]);
        b.switch_to_block(entry);
        let one = b.constant(1i64);
        let sum = b.iadd(params[0], one);
        b.jump(next, &[sum]);
        b.switch_to_block(next);
        b.ret(&[next_params[0]]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("caller3", TypeContext::new(), sig2);
        let (entry2, params2) = b2.create_block_with_params(&[(TypeId::I64, "x")]);
        b2.switch_to_block(entry2);
        let result = b2.call(FuncRef::new(0), &[params2[0]], &[TypeId::I64]);
        b2.ret(&[result[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "edge-parameter chain should inline");
        Verifier::with_ctx(caller.types.clone())
            .verify(&caller)
            .expect("inlined body must be valid IR");
    }

    /// 带分支的小型被调方：CFG 克隆内联（建续接块、克隆块、重映射分支与返回）。
    #[test]
    fn inline_branching_callee_clones_cfg() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("branching", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "x")]);
        let yes = b.create_block();
        let no = b.create_block();
        b.switch_to_block(entry);
        let zero = b.constant(0i64);
        let cond = b.icmp(IntCC::Slt, params[0], zero);
        b.branch(cond, yes, &[], no, &[]);
        b.switch_to_block(yes);
        let neg = b.isub(zero, params[0]);
        b.ret(&[neg]);
        b.switch_to_block(no);
        b.ret(&[params[0]]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("caller2", TypeContext::new(), sig2);
        let (entry2, params2) = b2.create_block_with_params(&[(TypeId::I64, "x")]);
        b2.switch_to_block(entry2);
        let result = b2.call(FuncRef::new(0), &[params2[0]], &[TypeId::I64]);
        let doubled = b2.iadd(result[0], result[0]);
        b2.ret(&[doubled]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "branching callee should be CFG-inlined");
        assert!(
            !caller
                .dfg
                .block_data_iter()
                .flat_map(|blk| blk.inst_order.iter())
                .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call)),
            "call should be removed"
        );
        Verifier::with_ctx(caller.types.clone())
            .verify(&caller)
            .expect("inlined CFG must be valid IR");
    }

    /// 带块参数的菱形（merge 块有参数、两条入边各送不同值）。
    #[test]
    fn inline_cfg_with_merged_block_parameter() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("diamond", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "x")]);
        let left = b.create_block();
        let right = b.create_block();
        let (merge, merge_params) = b.create_block_with_params(&[(TypeId::I64, "m")]);
        b.switch_to_block(entry);
        let zero = b.constant(0i64);
        let cond = b.icmp(IntCC::Slt, params[0], zero);
        b.branch(cond, left, &[], right, &[]);
        b.switch_to_block(left);
        let one = b.constant(1i64);
        let a = b.iadd(params[0], one);
        b.jump(merge, &[a]);
        b.switch_to_block(right);
        let two = b.constant(2i64);
        let c = b.iadd(params[0], two);
        b.jump(merge, &[c]);
        b.switch_to_block(merge);
        let out = b.iadd(merge_params[0], merge_params[0]);
        b.ret(&[out]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("caller4", TypeContext::new(), sig2);
        let (entry2, params2) = b2.create_block_with_params(&[(TypeId::I64, "x")]);
        b2.switch_to_block(entry2);
        let result = b2.call(FuncRef::new(0), &[params2[0]], &[TypeId::I64]);
        b2.ret(&[result[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "diamond callee should be CFG-inlined");
        Verifier::with_ctx(caller.types.clone())
            .verify(&caller)
            .expect("inlined diamond must be valid IR");
    }

    /// 无结果（void）的分支被调方（如 `swap_if_less`）：同样要能 CFG 克隆。
    #[test]
    fn inline_void_branching_callee_clones_cfg() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[]);
        let mut b = FunctionBuilder::new("void_branch", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "p")]);
        let yes = b.create_block();
        let no = b.create_block();
        b.switch_to_block(entry);
        let cond = b.load(params[0], TypeId::BOOL);
        b.branch(cond, yes, &[], no, &[]);
        b.switch_to_block(yes);
        let one = b.constant(1i64);
        b.store(one, params[0]);
        b.ret(&[]);
        b.switch_to_block(no);
        let zero = b.constant(0i64);
        b.store(zero, params[0]);
        b.ret(&[]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("caller6", TypeContext::new(), sig2);
        let (entry2, params2) = b2.create_block_with_params(&[(TypeId::PTR, "p")]);
        b2.switch_to_block(entry2);
        let _ = b2.call(FuncRef::new(0), &[params2[0]], &[]);
        let result = b2.load(params2[0], TypeId::I64);
        b2.ret(&[result]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "void branching callee should be CFG-inlined");
        assert!(
            !caller
                .dfg
                .block_data_iter()
                .flat_map(|blk| blk.inst_order.iter())
                .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call)),
            "call should be removed"
        );
        Verifier::with_ctx(caller.types.clone())
            .verify(&caller)
            .expect("inlined void CFG must be valid IR");
    }

    /// 含 StackAddr 的被调方不可克隆（栈地址属于被调方帧）。
    #[test]
    fn inline_rejects_stack_addr_callee() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("stacky", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "x")]);
        let other = b.create_block();
        b.switch_to_block(entry);
        let frame = b.stack_addr(0);
        let zero = b.constant(0i64);
        let cond = b.icmp(IntCC::Slt, params[0], zero);
        b.branch(cond, other, &[], other, &[]);
        b.switch_to_block(other);
        let loaded = b.load(frame, TypeId::I64);
        b.ret(&[loaded]);
        let callee = b.finish().expect("build");
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b2 = FunctionBuilder::new("caller5", TypeContext::new(), sig2);
        let (entry2, params2) = b2.create_block_with_params(&[(TypeId::I64, "x")]);
        b2.switch_to_block(entry2);
        let result = b2.call(FuncRef::new(0), &[params2[0]], &[TypeId::I64]);
        b2.ret(&[result[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "StackAddr callee must not be cloned");
    }
}
