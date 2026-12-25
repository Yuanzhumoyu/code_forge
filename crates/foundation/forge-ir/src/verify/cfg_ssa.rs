use super::*;

impl Verifier {
    pub(super) fn check_uses(&mut self, dfg: &DataFlowGraph) {
        // Collect all defined values
        let mut defined: HashSet<Value> = HashSet::new();
        for (v, _) in dfg.values() {
            defined.insert(v);
        }
        // **活定义集**：值存在 ≠ 它"还有定义"——指令可能已从块的 `inst_order` 里
        // 被摘掉（或整块被清空），而值仍被引用。只看 `dfg.values()` 会漏掉这一类：
        // v27 M6 实测（SCCP 清空不可达块之后），可达代码仍在引用被摘掉的常量值——
        // IR 打印成 `%v1`、后端拿到垃圾，编译"成功"但结果错。
        let mut live_insts: HashSet<Inst> = HashSet::new();
        for block in dfg.block_data_iter() {
            for &i in &block.inst_order {
                live_insts.insert(i);
            }
        }
        let is_live = |v: Value| -> bool {
            let Some(vd) = dfg.value_data_opt(v) else {
                return false;
            };
            match vd.def {
                // 墓碑（Nop）不算活定义：值仍被引用时是真错误（此前放行 ⇒ 静默通过）。
                ValueDef::Inst(i, _) => live_insts.contains(&i) && !dfg.inst_data(i).is_tombstone(),
                ValueDef::Param(b, idx) => {
                    (b.0 as usize) < dfg.block_count() && (idx as usize) < dfg.block(b).params.len()
                }
                // 聚合常量 / 未定义占位：不需要指令定义。
                ValueDef::AggConst(_) | ValueDef::UndefNamed(_) => true,
            }
        };

        for (inst, instruction) in dfg.insts() {
            for &operand in &instruction.operands {
                if !defined.contains(&operand) || !is_live(operand) {
                    self.errors.push(VerifyError::UndefinedValue {
                        value: operand,
                        user: inst,
                        block: instruction.block,
                    });
                }
            }
        }

        // Check terminator values（终结符是指令 ⇒ 诊断点名真实指令句柄）
        for (block, _block_data) in dfg.blocks() {
            let term_inst = dfg.block_terminator(block);
            for val in dfg.term_used_values(block) {
                if !defined.contains(&val) {
                    self.errors.push(VerifyError::UndefinedValue {
                        value: val,
                        user: term_inst.expect("终结符用值来自终结符指令"),
                        block,
                    });
                }
            }
        }
    }

    pub(super) fn check_block_params(&mut self, func: &Function, types: Option<&TypeStore>) {
        let dfg = &func.dfg;
        // 签名从校验入口的唯一快照读取；`None` 只在缺类型上下文时出现（另有诊断）。
        let signature_rets: Vec<TypeId> = match types {
            Some(store) => store.get_signature(func.signature).returns.clone(),
            None => func.return_types(),
        };
        // 复用 Function 的惰性 predecessors 缓存（避免每块全函数扫描的 O(B²)）
        let preds = func.predecessors();

        for (block, block_data) in dfg.blocks() {
            let expected_params = block_data.params.len();

            // 仅遍历本块的实际前驱，检查其终结符传给本块的参数
            if let Some(block_preds) = preds.get(block) {
                for &pred in block_preds {
                    if dfg.block_opt(pred).is_none() {
                        continue;
                    }
                    // 前驱终结符指令（诊断点名它）+ 传给本块的实参（投影读取）
                    let pred_term_inst =
                        dfg.block_terminator(pred).expect("前驱已终止（投影命中）");
                    if let Some((_, then_block, then_args, else_block, else_args)) =
                        dfg.term_branch(pred)
                    {
                        if then_block == block {
                            if then_args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: then_args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    then_block,
                                    then_args,
                                    block_data,
                                );
                            }
                        }
                        if else_block == block {
                            if else_args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: else_args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    else_block,
                                    else_args,
                                    block_data,
                                );
                            }
                        }
                    } else if let Some((target, args)) = dfg.term_jump(pred) {
                        if target == block {
                            if args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    target,
                                    args,
                                    block_data,
                                );
                            }
                        }
                    } else if let Some(view) = dfg.term_switch(pred) {
                        let default_block = view.default_block;
                        let default_args = view.default_args;
                        // Default case
                        if default_block == block {
                            if default_args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: default_args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    default_block,
                                    default_args,
                                    block_data,
                                );
                            }
                        }
                        // Case branches
                        for case in view.cases.iter() {
                            let case_block = case.target;
                            let case_args = case.args;
                            if case_block == block {
                                if case_args.len() != expected_params {
                                    self.errors.push(VerifyError::BlockParamCountMismatch {
                                        inst: pred_term_inst,
                                        block: pred,
                                        expected: expected_params,
                                        found: case_args.len(),
                                    });
                                } else {
                                    Self::check_arg_types(
                                        &mut self.errors,
                                        dfg,
                                        case_block,
                                        case_args,
                                        block_data,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            // Check Return: 数量与类型都须匹配签名
            if let Some(values) = dfg.term_return_values(block) {
                let ret_inst = dfg
                    .block_terminator(block)
                    .expect("ret 投影命中 ⇒ 终结符指令存在");
                if values.len() != signature_rets.len() {
                    self.errors.push(VerifyError::ReturnTypeMismatch {
                        inst: ret_inst,
                        block,
                        expected: signature_rets.len(),
                        found: values.len(),
                    });
                } else {
                    for (i, (&v, &expected)) in values.iter().zip(signature_rets.iter()).enumerate()
                    {
                        if let Some(found) = dfg.value_type(v)
                            && found != expected
                        {
                            self.errors.push(VerifyError::ReturnValueTypeMismatch {
                                inst: ret_inst,
                                block,
                                ret_idx: i,
                                expected,
                                found,
                            });
                        }
                    }
                }
            }
        }
    }

    /// Check that jump/branch arguments match target block parameter types.
    pub(super) fn check_arg_types(
        errors: &mut Vec<VerifyError>,
        dfg: &DataFlowGraph,
        target_block: Block,
        args: &[Value],
        target_data: &crate::ir::dfg::BlockData,
    ) {
        for (idx, (&arg, &param_ty)) in args.iter().zip(target_data.params.iter()).enumerate() {
            if let Some(arg_ty) = dfg.value_type(arg)
                && arg_ty != param_ty
            {
                errors.push(VerifyError::BlockArgTypeMismatch {
                    block: target_block,
                    param_idx: idx,
                    expected: param_ty,
                    found: arg_ty,
                });
            }
        }
    }

    pub(super) fn check_terminators(&mut self, dfg: &DataFlowGraph) {
        for (block, _block_data) in dfg.blocks() {
            if dfg.term_kind(block) == Some(TermKind::AsmBr) {
                let term = dfg.block_terminator(block).unwrap();
                if let Some(view) = dfg.term_asm_br(block) {
                    for edge in view.edges {
                        if let Some(target) = dfg.block_opt(edge.target) {
                            if edge.args.len() != target.params.len() {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: term,
                                    block,
                                    expected: target.params.len(),
                                    found: edge.args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    edge.target,
                                    edge.args,
                                    target,
                                );
                            }
                        }
                    }
                } else {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst: term,
                        detail: "invalid AsmBr encoding".into(),
                    });
                }
            }
            // 块从未设置终结符（构建遗漏）→ MissingTerminator。
            // FunctionBuilder::finish 有防御，但手构 dfg 的函数可绕过，verify 必须兜底。
            if dfg.term_kind(block).is_none() {
                self.errors.push(VerifyError::MissingTerminator { block });
            }
            // 全部跳转目标必须存在（投影读取；Unreachable 是合法显式终结符）。
            // 用 succ 集合而不是逐变体 match：目标集合的语义在 `block_successors`
            // 里只有一处定义（S4-e 起 forge-opt 也走同一处）。
            for target in dfg.block_successors(block) {
                if dfg.block_opt(target).is_none() {
                    self.errors.push(VerifyError::InvalidTerminatorTarget {
                        inst: dfg
                            .block_terminator(block)
                            .expect("后继存在 ⇒ 终结符指令存在"),
                        block,
                        target,
                    });
                }
            }
        }
    }

    pub(super) fn check_use_lists(&mut self, func: &Function) {
        if let Err(errors) = func.use_lists.verify(&func.dfg) {
            self.errors
                .push(VerifyError::UseListInconsistency { details: errors });
        }
    }

    pub(super) fn check_reachability(&mut self, func: &Function) {
        // BFS from the entry block — if no entry block, already reported in check_entry
        let entry = match func.entry_block {
            Some(e) => e,
            None => return,
        };

        let mut reachable = HashSet::new();
        let mut worklist = vec![entry];
        reachable.insert(entry);

        while let Some(block) = worklist.pop() {
            for succ in func.dfg.block_successors(block) {
                if reachable.insert(succ) {
                    worklist.push(succ);
                }
            }
        }

        for (block, block_data) in func.dfg.blocks() {
            if !reachable.contains(&block) {
                // P0-14 修复：豁免**近空**不可达块——结构化控制流（if-else
                // 双方 return）合法产生死 merge 块（至多 1 条内部指令/无参数，
                // LLVM 亦允许 unreachable 块）。多条指令的不可达块才是可疑
                // 产物（死代码泄漏 / 未初始化）。
                let is_dead_merge =
                    block_data.inst_order.len() <= 1 && block_data.param_values.is_empty();
                if !is_dead_merge {
                    self.errors.push(VerifyError::UnreachableBlock { block });
                }
            }
        }
    }

    /// Check that every ValueDef is consistent with the DFG state.
    /// - ValueDef::Inst(i, idx): i exists and idx < opcode.result_count()
    /// - ValueDef::Param(b, idx): b exists and idx < block.params.len()
    ///
    /// 已删除指令（Nop 墓碑）的残留值：仅当**仍被使用**时才是错误
    /// （`Function::kill_inst` 的正常结果是留下无使用者的 VOID 残留值）。
    ///
    /// 同一条"残留值只看是否仍被使用"的纪律也适用于**活指令被清空结果**的场景
    /// （v31：聚合返回/va_arg 聚合档会把 call 的 results 清掉、把旧结果值登记成
    /// "住在缓冲里"）——此时旧值已无使用者，它不再是可观察的 SSA 定义。
    pub(super) fn check_value_defs(&mut self, func: &Function) {
        let dfg = &func.dfg;
        for (value, vd) in dfg.values() {
            match vd.def {
                ValueDef::Inst(inst, result_idx) => {
                    if (inst.0 as usize) >= dfg.inst_count() {
                        self.errors.push(VerifyError::ValueDefMismatch {
                            value,
                            expected_def: format!("inst {} result {}", inst, result_idx),
                            found_def: "inst out of bounds".to_string(),
                        });
                        continue;
                    }
                    let inst_data = &dfg.inst_data(inst);
                    if inst_data.is_tombstone() {
                        if func.use_lists.use_count(value) > 0 {
                            self.errors.push(VerifyError::ValueDefMismatch {
                                value,
                                expected_def: format!("inst {} result {}", inst, result_idx),
                                found_def: "inst is deleted (Nop) but value is still used"
                                    .to_string(),
                            });
                        }
                    } else if result_idx as usize >= inst_data.results.len() {
                        // 与墓碑/块参数同构：结果被清空的**旧值**若已无使用者，
                        // 它是残留定义（不可观察），不是"活值定义错位"。
                        if func.use_lists.use_count(value) > 0 {
                            self.errors.push(VerifyError::ValueDefMismatch {
                                value,
                                expected_def: format!(
                                    "inst {} result {} (opcode {} produces {} results)",
                                    inst,
                                    result_idx,
                                    inst_data.opcode.mnemonic(),
                                    inst_data.results.len()
                                ),
                                found_def: "result index out of bounds but value is still used"
                                    .to_string(),
                            });
                        }
                    }
                }
                ValueDef::Param(block, param_idx) => {
                    if (block.0 as usize) >= dfg.block_count() {
                        self.errors.push(VerifyError::ValueDefMismatch {
                            value,
                            expected_def: format!("block {} param {}", block, param_idx),
                            found_def: "block out of bounds".to_string(),
                        });
                        continue;
                    }
                    let block_data = &dfg.block(block);
                    if param_idx as usize >= block_data.params.len() {
                        // 与 `ValueDef::Inst` 的墓碑容忍同构：**被删掉的块参数**（例如
                        // `block-param-coalesce` 做过 RAUW + `remove_block_param`）会留下一个
                        // **已无使用者**的残值，其 def 自然越界。只有"仍被使用"才是错误
                        //——此前这里硬报错，于是优化管线一跑就炸（v27 M5 账本第 8 条）。
                        if func.use_lists.use_count(value) > 0 {
                            self.errors.push(VerifyError::ValueDefMismatch {
                                value,
                                expected_def: format!(
                                    "block {} param {} (block has {} params)",
                                    block,
                                    param_idx,
                                    block_data.params.len()
                                ),
                                found_def: "param index out of bounds but value is still used"
                                    .to_string(),
                            });
                        }
                    }
                }
                ValueDef::AggConst(agg_id) => {
                    // 聚合常量值：常量池引用（越界防御）
                    if func.constants.agg(agg_id).is_none() {
                        self.errors.push(VerifyError::ValueDefMismatch {
                            value,
                            expected_def: format!("agg const {agg_id:?}"),
                            found_def: "aggregate id out of bounds".to_string(),
                        });
                    }
                }
                // 未定义引用占位（前向引用/故意未定义——合法,不校验）
                ValueDef::UndefNamed(_) => {}
            }
        }
    }

    /// Check that every use of a value is dominated by its definition.
    pub(super) fn check_dominance(&mut self, func: &Function) {
        let entry = match func.entry_block {
            Some(e) => e,
            None => return,
        };

        // 使用 Function 的惰性支配树缓存（不再重复构建）
        let domtree = func.dominator_tree();
        if domtree.block_count() == 0 {
            return;
        }

        // For each instruction, check each operand
        for (inst, instruction) in func.dfg.insts() {
            let user_block = instruction.block;
            for &operand in &instruction.operands {
                // Find the defining block
                let def_block = match func.dfg.value_def(operand) {
                    // 聚合常量值：无定义块（常量），视为 entry（恒可达）
                    Some(ValueDef::AggConst(_)) => entry,
                    // 未定义引用占位：无定义块,视为 entry（恒可达——第二十九轮）
                    Some(ValueDef::UndefNamed(_)) => entry,
                    Some(ValueDef::Inst(def_inst, _)) => {
                        // Look up the instruction's block
                        func.dfg
                            .inst_data_opt(*def_inst)
                            .map(|i| i.block)
                            .unwrap_or(user_block)
                    }
                    Some(ValueDef::Param(def_block, _)) => *def_block,
                    None => continue, // undefined value — already reported
                };

                // Block params are defined at block entry and dominate
                // all instructions in that block. Skip self-dominance check.
                if def_block != user_block && !domtree.dominates(def_block, user_block) {
                    self.errors.push(VerifyError::DominanceViolation {
                        value: operand,
                        user: inst,
                        user_block,
                        def_block,
                    });
                }
            }
        }

        // Check terminator values（用专用错误变体，不再伪造 Inst(u32::MAX)）。
        // 异常边豁免：Invoke 的 unwind_args（异常路径传值）不受正常支配树约束——
        // unwind 边是隐式异常路径，其值不要求定义块支配 unwind 块（LLVM 语义）。
        for (block, _block_data) in func.dfg.blocks() {
            let vals: Vec<Value> =
                if let Some((_, args, _, _, normal_args, _, _)) = func.dfg.term_invoke(block) {
                    let mut v = args.to_vec();
                    v.extend_from_slice(normal_args);
                    v
                } else {
                    func.dfg.term_used_values(block)
                };
            for val in vals {
                let def_block = match func.dfg.value_def(val) {
                    Some(ValueDef::AggConst(_)) => entry,
                    Some(ValueDef::UndefNamed(_)) => entry,
                    Some(ValueDef::Inst(def_inst, _)) => func
                        .dfg
                        .inst_data_opt(*def_inst)
                        .map(|i| i.block)
                        .unwrap_or(entry),
                    Some(ValueDef::Param(def_block, _)) => *def_block,
                    None => continue,
                };

                if def_block != block && !domtree.dominates(def_block, block) {
                    self.errors.push(VerifyError::TerminatorDominanceViolation {
                        value: val,
                        inst: func
                            .dfg
                            .block_terminator(block)
                            .expect("终结符用值来自终结符指令"),
                        block,
                        def_block,
                    });
                }
            }
        }
    }

    /// 检查同块 SSA 位置序：指令使用某值前，其定义必须已出现
    /// （块参数视为块开头已定义）。块间支配由 [`Self::check_dominance`] 负责。
    pub(super) fn check_inst_order(&mut self, func: &Function) {
        let dfg = &func.dfg;
        for (block, block_data) in dfg.blocks() {
            let mut defined: HashSet<Value> = block_data.param_values.iter().copied().collect();
            for &inst_id in &block_data.inst_order {
                let inst = match dfg.inst_data_opt(inst_id) {
                    Some(i) => i,
                    None => continue,
                };
                // 跳过已删除（Nop 墓碑）指令
                if inst.is_tombstone() {
                    continue;
                }
                // 结果数必须与 opcode 元数据一致（Store/Trap 无结果、overflow 双结果）。
                // Call 的结果由签名决定，InlineAsm 的结果由约束决定（在目标汇编
                // 展开时核对 in/out/inout）。这些变长操作不能套 opcode 的固定结果数。
                let expected_results = match inst.opcode {
                    Opcode::Call | Opcode::CallIndirect | Opcode::InlineAsm => inst.results.len(),
                    op => op.result_count() as usize,
                };
                if inst.results.len() != expected_results {
                    self.errors.push(VerifyError::ResultCountMismatch {
                        inst: inst_id,
                        opcode: inst.opcode.mnemonic().to_string(),
                        expected: expected_results,
                        found: inst.results.len(),
                    });
                }
                for &op in &inst.operands {
                    if defined.contains(&op) {
                        continue;
                    }
                    // 未在已定义集合中：若定义在同块（靠后位置）则为顺序违规；
                    // 跨块 use 由支配检查报告
                    if let Some(ValueDef::Inst(def_inst, _)) = dfg.value_def(op)
                        && dfg
                            .inst_data_opt(*def_inst)
                            .is_some_and(|d| d.block == block)
                    {
                        self.errors.push(VerifyError::InstOrderViolation {
                            value: op,
                            user: inst_id,
                            block,
                        });
                    }
                }
                for &r in &inst.results {
                    defined.insert(r);
                }
            }
        }
    }

    /// Check that non-void functions have Return on every path.
    pub(super) fn check_path_termination(&mut self, func: &Function, types: Option<&TypeStore>) {
        // Skip void functions（签名来自校验入口的快照；None 时回退便捷口）。
        let void = match types {
            Some(store) => store.get_signature(func.signature).returns.is_empty(),
            None => func.return_types().is_empty(),
        };
        if void {
            return;
        }

        let entry = match func.entry_block {
            Some(e) => e,
            None => return,
        };

        // BFS from entry，收集所有可达块
        let mut visited = HashSet::new();
        let mut worklist = vec![entry];
        visited.insert(entry);

        while let Some(block) = worklist.pop() {
            for succ in func.dfg.block_successors(block) {
                if visited.insert(succ) {
                    worklist.push(succ);
                }
            }
        }

        // 可达且无后继的块必须终结于 Return（Unreachable 合法——显式死代码）
        for (block, _) in func.dfg.blocks() {
            if !visited.contains(&block) {
                continue; // unreachable blocks already reported
            }
            let kind = func.dfg.term_kind(block);
            let succs = func.dfg.block_successors(block);
            if succs.is_empty()
                && kind != Some(TermKind::Return)
                // 显式 unreachable 是合法死代码；
                // 从未设置终结符的块（`None`）是构建遗漏 → PathWithoutReturn
                // （`check_terminators` 另报 MissingTerminator，两处独立兜底）
                && kind != Some(TermKind::Unreachable)
                && kind != Some(TermKind::AsmBr)
            {
                self.errors
                    .push(VerifyError::PathWithoutReturn { last_block: block });
            }
        }
    }

    /// 墓碑规范形态（v3 S2/S6）：`is_tombstone()` 为真者不得仍带 operands/
    /// immediates/附件——墓碑化只有一条实现，手写"只把 opcode 改成 Nop"会留下
    /// 陈旧状态（dump/诊断会看到"删了却还带 TBAA/融合标签"）。
    pub(super) fn check_tombstones(&mut self, dfg: &DataFlowGraph) {
        // 用**原始 arena** 迭代：insts() 会跳过墓碑，校验器必须看到全部
        for (inst_id, inst) in dfg.all_insts() {
            if !inst.is_tombstone() {
                continue;
            }
            let bad: [(&str, bool); 5] = [
                ("operands", !inst.operands.is_empty()),
                ("immediates", !inst.immediates.is_empty()),
                ("metadata", !inst.metadata().is_empty()),
                ("param_attrs", !inst.param_attrs.is_empty()),
                ("call", inst.call.is_some()),
            ];
            for (what, is_bad) in bad {
                if is_bad {
                    self.errors.push(VerifyError::TombstoneNotCanonical {
                        inst: inst_id,
                        what: what.to_string(),
                    });
                }
            }
        }
    }

    // 说明：这里**没有**"缓存陈旧"检查了（v3 S6 后续，2026-09-16）。
    //
    // 上一片加的 `AnalysisCacheStale` 是 `OnceLock` 时代的补丁：缓存一旦初始化就
    // 只能靠调用方记得失效，校验器只能事后重算比对来抓漏网。现在缓存槽按
    // `crate::analysis::AnalysisRevision` 自校验（结构修订号由 DFG 在块增删 /
    // 终结符写入 / 终结符墓碑化时前进），过期即重算并返回快照 ⇒ **陈旧结果不可能
    // 被读到**，"忘了失效"不再是缺陷；检查与错误码一并删除（错误码 32 → 31）。
}
