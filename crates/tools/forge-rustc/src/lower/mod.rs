//! MIR → code-forge IR 降级（手写 lowering 核心）。
//!
//! 入口：`LowerCtxt::new` + `lower_body`。方法按职责拆分到子模块：
//! `statement`/`rvalue`/`place`/`vtable`/`const_eval`（同类型多 impl 块）。

pub(crate) use crate::error::ForgeError;
pub(crate) use crate::func_ref::FuncRefTable;
pub(crate) use crate::layout::layout_bytes;
use crate::prelude::*;
pub(crate) use crate::rustc_compat::substs_first_ty;
pub(crate) use crate::types::map_type;

mod assert;
mod atomic;
pub(crate) mod const_eval;
mod debug;
mod drop;
mod enum_value;
mod inline_asm;
mod integer;
pub(crate) mod intrinsics;
mod llvm_intrinsics;
mod memory;
mod params;
pub(crate) mod place;
mod pointer;
pub(crate) mod rvalue;
mod simd;
pub(crate) mod statement;
mod storage;
mod tls;
mod volatile;
pub(crate) mod vtable;

pub(crate) struct LocalSlot {
    /// 入口 Alloca 的对象地址；布局和最终帧偏移交由后端决定。
    addr: Value,
    /// ABI 使用的值类型；内存访问另按对象表示选择宽度。
    ty: TypeId,
    /// 不定长参数的槽保存宽指针；对象由调用方持有到本次调用结束。
    indirect_layout: Option<pointer::PointerLayout>,
    /// Exact storage passed to allocate_object, including the wide-pointer
    /// storage representation of an unsized local.
    storage_layout: crate::dwarf::collection::Layout,
}

pub(crate) struct LowerCtxt<'tcx, 'f> {
    pub(crate) tcx: TyCtxt<'tcx>,
    /// 前端约定映射和机器码编译共用同一后端、ABI 与资源快照。
    compilation: &'f crate::compile::Compilation,
    pub(crate) body: &'tcx Body<'tcx>,
    /// 单态化实例用于解释内联来源和源码函数签名。
    instance: Instance<'tcx>,
    /// 函数显示名(def_path_str),FORGE_TRACE_FN 诊断用。
    pub(crate) fn_name: String,
    /// mangled 符号名（对象文件符号，DWARF reloc 目标）。
    pub(crate) sym_name: String,
    pub(crate) builder: FunctionBuilder,
    /// MIR local → 地址稳定的栈槽。提升为 SSA 由后续优化器完成。
    pub(crate) locals: HashMap<mir::Local, LocalSlot>,
    pub(crate) blocks: HashMap<mir::BasicBlock, Block>,
    /// 跨函数共享的 FuncRef 表（直接调用的重定位符号映射）。
    pub(crate) func_refs: &'f mut FuncRefTable,
    /// 输出缓冲地址，入口以 PTR + sret 属性接收；Return 写缓冲后由 ABI 层回送地址。
    pub(crate) sret_ptr: Option<Value>,
    /// 定义侧 FnAbi 的返回模式；不能以 ScalarPair 布局代替传递模式。
    own_sret: bool,
    /// `#[unsafe(naked)]`：**不建栈槽、不做入口收参**（裸函数的参数直接留在 ABI
    /// 寄存器里，由函数体里的汇编自己读）。与 IR `NO_FRAME` 配对使用。
    pub(crate) naked: bool,
    /// 定义、收参、返回共用的 FnAbi 载体计划。
    own_boundary: crate::abi::params::Boundary,
    caller_location: Option<Value>,
    requires_caller_location: bool,
    /// 本函数**直接引用**的被调实例（符号名 + Instance）：后端据此在 rustc 的
    /// CGU 分区没有包含某个 AvailableExternally 实例时**按需补编**（-O1+ 的
    /// MIR inliner 会把 #[inline] 实例内联掉、不留定义；forge 优化器没有内联
    /// pass ⇒ 直接调用点会留未定义符号）。
    pub(crate) referenced: &'f mut Vec<(String, Instance<'tcx>)>,
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// `naked = true`（`#[unsafe(naked)]`）：**一个栈槽都不建**——裸函数不许有栈帧，
    /// 它的函数体只有汇编（参数直接落 ABI 寄存器、由汇编自己读）。
    pub(crate) fn new(
        tcx: TyCtxt<'tcx>,
        instance: &Instance<'tcx>,
        body: &'tcx Body<'tcx>,
        func_refs: &'f mut FuncRefTable,
        referenced: &'f mut Vec<(String, Instance<'tcx>)>,
        naked: bool,
        compilation: &'f crate::compile::Compilation,
    ) -> Result<Self, ForgeError> {
        let types = TypeContext::new();
        types.borrow_mut().data_layout = crate::types::ir_data_layout(tcx);
        let own_boundary = crate::abi::params::definition(tcx, compilation, instance, &types)?;
        let own_sret = matches!(
            own_boundary.result.passing,
            crate::abi::params::Passing::Indirect { .. }
        );
        let sig = params::signature(&own_boundary);
        // 函数名（display 用）：闭包/内部 shim 的 DefId 无 item_name（ICE），
        // 用 def_path_str 安全获取（如 `crate::main::{{closure}}`）
        let name = crate::trace::def_path(tcx, instance.def_id());
        let mut builder = FunctionBuilder::new(name.as_str(), types, sig)
            .with_instruction_trace(crate::trace::trace_enabled("IR", compilation.traces()));
        // 必须先安装目标布局：宿主位宽和默认 TypeContext 均不能代表目标。
        let data_layout = builder.type_ctx().borrow().data_layout.clone();
        builder.set_data_layout(data_layout);
        let mut param_attrs = Vec::new();
        if own_sret {
            param_attrs.push(own_boundary.result.sret_attributes(builder.type_ctx())?);
        }
        param_attrs.extend(
            own_boundary
                .params
                .iter()
                .flat_map(|p| p.slots())
                .map(|(_, attrs)| attrs),
        );
        builder.set_param_attrs(param_attrs);
        let (entry, _) = builder.create_entry_block();
        // 为每个 local 按 rustc 目标布局创建静态对象，包括可取址的 ZST。
        // 槽覆盖全部 local（含返回槽 _0 与参数），循环回边后重新 load
        // 保证重定义可见；聚合类型（结构体/元组/数组）的槽按真实大小分配。
        let mut locals = HashMap::new();
        let args_set: std::collections::HashSet<mir::Local> = body.args_iter().collect();
        for (i, local_decl) in body.local_decls.iter().enumerate() {
            // naked：不建槽（见 `new` 的文档），直接跳过。
            if naked {
                break;
            }
            let local = mir::Local::from_usize(i);
            let ty = map_type(local_decl.ty, tcx, builder.type_ctx())?;
            let layout = tcx
                .layout_of(ty::PseudoCanonicalInput {
                    typing_env: ty::TypingEnv::fully_monomorphized(),
                    value: local_decl.ty,
                })
                .map_err(|e| ForgeError::Message(format!("local layout: {e:?}")))?;
            let (storage_layout, indirect_layout) = if layout.is_unsized() {
                let pointer_ty = Ty::new_mut_ptr(tcx, local_decl.ty);
                let pointer_layout = tcx
                    .layout_of(ty::PseudoCanonicalInput {
                        typing_env: ty::TypingEnv::fully_monomorphized(),
                        value: pointer_ty,
                    })
                    .map_err(|e| {
                        ForgeError::Message(format!("unsized local pointer layout: {e:?}"))
                    })?;
                let indirect = pointer::pointer_layout(tcx, pointer_ty, builder.type_ctx())?
                    .ok_or_else(|| {
                        ForgeError::Message("unsized local lacks metadata layout".into())
                    })?;
                (pointer_layout, Some(indirect))
            } else {
                (layout, None)
            };
            let size = storage_layout.size.bytes();
            // 原生标量局部用 `alloca <ty>, count 1`，使 mem2reg 能提升为 SSA；
            // 聚合/指针/逐字节对象仍用 i8 计数缓冲（见 `allocate_local`）。
            let addr =
                storage::allocate_local(&mut builder, ty, size, storage_layout.align.bytes())?;
            if crate::trace::trace_enabled("SLOT", compilation.traces()) {
                let kind = if i == 0 {
                    "ret"
                } else if args_set.contains(&local) {
                    "arg"
                } else {
                    "loc"
                };
                eprintln!(
                    "[forge] slot _{} [{}] size={} addr={:?} ty={}",
                    i, kind, size, addr, local_decl.ty
                );
            }
            locals.insert(
                local,
                LocalSlot {
                    addr,
                    ty,
                    indirect_layout,
                    storage_layout: crate::dwarf::collection::storage_layout(tcx, storage_layout),
                },
            );
        }
        // mangled 符号名（与 backend.rs add_function 的对象符号一致）
        let sym_name = symbol_name_for_instance(tcx, instance, compilation.traces());
        Ok(LowerCtxt {
            tcx,
            compilation,
            body,
            fn_name: name.clone(),
            sym_name,
            builder,
            locals,
            blocks: HashMap::from([(mir::START_BLOCK, entry)]),
            func_refs,
            sret_ptr: None,
            own_sret,
            naked,
            own_boundary,
            instance: *instance,
            caller_location: None,
            requires_caller_location: instance.def.requires_caller_location(tcx),
            referenced,
        })
    }
    /// switchInt 的判别值：枚举（Adt）discr 先读判别（switchInt 的 case 是
    /// 变体索引）——rustc 的 MIR 有时直接 switchInt 枚举值本身而不先
    /// `discriminant` rvalue（如 Range::next 的 `switchInt(move _7)` 判别
    /// Option<i32>，nested_loop_break_outer 挂起实证：直接 load 整个
    /// ScalarPair（8 字节）与 case 0/1 比较永不匹配 → otherwise
    /// unreachable → panic handler 死循环）。与 rustc codegen 的隐式
    /// discriminant 一致；非枚举（bool/整数）走原 lower_operand。
    fn lower_switch_discr(&mut self, discr: &Operand<'tcx>) -> Result<Value, ForgeError> {
        if crate::trace::trace_enabled("DISCR", self.compilation.traces()) {
            let t = discr.ty(&self.body.local_decls, self.tcx);
            eprintln!("[forge] SWITCH-DISCR operand={discr:?} ty={t}");
        }
        if let Operand::Move(p) | Operand::Copy(p) = discr {
            let ty = p.ty(&self.body.local_decls, self.tcx).ty;
            if matches!(ty.kind(), ty::TyKind::Adt(adt, _) if adt.is_enum()) {
                return self.lower_rvalue(&Rvalue::Discriminant(p.clone()));
            }
        }
        self.lower_operand(discr)
    }

    /// WA-24：const 判别求值——switchInt 判别为编译期常量（Operand::Constant
    /// 可求值，或 RuntimeChecks 恒 0）时返回 Some(值)。供 const 折叠与
    /// 可达性分析共用（与 TerminatorKind::SwitchInt 的折叠分支一致）。
    fn const_switch_discr(&self, discr: &Operand<'tcx>) -> Option<i128> {
        match discr {
            Operand::Constant(c) => {
                let scalar = c.const_.try_to_scalar_int().or_else(|| {
                    c.const_
                        .try_eval_scalar_int(self.tcx, ty::TypingEnv::fully_monomorphized())
                });
                scalar.map(|s| {
                    let bits = s.to_bits(s.size());
                    match s.size().bytes() {
                        1 => (bits as u8) as i128,
                        2 => (bits as u16) as i128,
                        4 => (bits as u32) as i128,
                        _ => bits as i128,
                    }
                })
            }
            Operand::RuntimeChecks(_) => Some(0),
            _ => None,
        }
    }

    /// WA-24：可达基本块集合——从 entry 出发 BFS，switchInt 按 const 判别
    /// 折叠只取目标分支；不可达块（UbChecks=false 时的 precondition_check
    /// 调用块等）不 lower（否则其 Call 引用 core rlib 缺失符号 → LNK2019）。
    fn reachable_blocks(&self) -> Result<std::collections::HashSet<mir::BasicBlock>, ForgeError> {
        use rustc_middle::mir::TerminatorKind;
        let body = self.body;
        let mut reachable = std::collections::HashSet::new();
        let mut queue = vec![mir::START_BLOCK];
        while let Some(bb) = queue.pop() {
            if !reachable.insert(bb) {
                continue;
            }
            let Some(bb_data) = body.basic_blocks.get(bb) else {
                continue;
            };
            // 无居留构造终止控制流，不能再把原MIR后继建成孤立块；孤立块中的
            // 入口栈槽引用将违反支配关系。建块与发射必须共享这条边界。
            let mut uninhabited = false;
            for statement in &bb_data.statements {
                if self.statement_is_uninhabited(statement)? {
                    uninhabited = true;
                    break;
                }
            }
            if uninhabited {
                continue;
            }
            match &bb_data.terminator().kind {
                TerminatorKind::Goto {
                    target,
                    loop_hint_attrs: _,
                } => queue.push(*target),
                TerminatorKind::SwitchInt { discr, targets } => {
                    if let Some(v) = self.const_switch_discr(discr) {
                        // 折叠：只推目标分支
                        let tgt = targets
                            .iter()
                            .find(|(cv, _)| *cv as i128 == v)
                            .map(|(_, bb)| bb)
                            .unwrap_or_else(|| targets.otherwise());
                        queue.push(tgt);
                    } else {
                        queue.extend(targets.iter().map(|(_, bb)| bb));
                        queue.push(targets.otherwise());
                    }
                }
                TerminatorKind::Call {
                    target: Some(t), ..
                } => {
                    queue.push(*t);
                }
                TerminatorKind::Assert { target, .. } => queue.push(*target),
                TerminatorKind::Drop { target, .. } => queue.push(*target),
                TerminatorKind::FalseEdge { real_target, .. } => queue.push(*real_target),
                // v27 M2：内联 asm 的落点（`destination`）——虽然下面的降级会**明确拒绝**
                // 内联 asm，可达性分析仍要如实走它的落点（否则开启 `-C debuginfo` 或
                // 诊断路径时会把其后的块当不可达）。
                TerminatorKind::InlineAsm { targets, .. } => {
                    // 落点 = `targets[0]`（除非 `options(noreturn)` / `naked_asm!`，此时 targets 为空）；
                    // `targets[1..]` = `label` 操作数的目标基本块——汇编可以**跳过去**，
                    // 所以它们同样是可达块（v27 M6-94：漏掉会让 label 目标被当不可达 ⇒
                    // 没有 IR 落点，编不出跳转）。本 nightly 的字段名是
                    // `targets: Box<[BasicBlock]>`，不是 `destination`。
                    queue.extend(targets.iter().copied());
                }
                _ => {}
            }
        }
        Ok(reachable)
    }
    pub(crate) fn lower_body(mut self, body: &Body<'tcx>) -> Result<Function, ForgeError> {
        if crate::trace::trace_enabled("FN", self.compilation.traces()) {
            eprintln!("[forge] === fn: {}", self.fn_name);
        }
        if crate::trace::trace_enabled("MIR", self.compilation.traces()) {
            eprintln!("[forge] MIR body dump:\n{body:?}");
        }
        // 记录函数声明的完整来源；合成 span 不借用其他函数的位置。
        // 符号与对象定义一致；backend.rs 仅在 debuginfo 开启时生成调试段。
        if let Some(location) = crate::source_location::from_span(self.tcx, body.span) {
            self.func_refs.add_line_entry(&self.sym_name, location);
        }
        // C2 debuginfo 调研：dump rustc 的 var_debug_info（源变量清单：
        // name/place/scope）——LLVM/cranelift 的变量 DIE 都从它出发。
        if crate::trace::trace_enabled("VAR", self.compilation.traces()) {
            for (vi, vdi) in body.var_debug_info.iter().enumerate() {
                eprintln!("[forge] var#{vi} {vdi:?}");
            }
            eprintln!("[forge] source_scopes: {:?}", body.source_scopes);
        }
        // Capture the owned storage/type/projection graph only for full debug.
        // Final locations are supplied by the successful compiled artifact.
        if self.tcx.sess.opts.debuginfo == rustc_session::config::DebugInfo::Full {
            let debug = self.debug_function()?;
            self.func_refs.add_function_debug(debug)?;
        }
        // 入口与签名消费同一份目标 FnAbi 计划；向量和聚合不再以大小阈值重分类。
        let sret = self.own_sret;
        let entry_bb = mir::BasicBlock::from_usize(0);
        let entry_blk = self.blocks[&entry_bb];
        let entry_params = self.builder.block_params(entry_blk);

        // 2. 为其他 MIR 基本块创建 block——跳过不可达块（WA-24：const 判别
        // 折叠使部分块不可达；若预创建且不 lower，finish 断言"块无终结符"）
        let reachable = self.reachable_blocks()?;
        for (bb_idx, _) in body.basic_blocks.iter().enumerate().skip(1) {
            let bb = mir::BasicBlock::from_usize(bb_idx);
            if !reachable.contains(&bb) {
                if crate::trace::trace_enabled("BLOCK", self.compilation.traces()) {
                    eprintln!("[forge] pre-skip unreachable bb{bb_idx}");
                }
                continue;
            }
            if !self.blocks.contains_key(&bb) {
                let blk = self.builder.create_block();
                self.blocks.insert(bb, blk);
            }
        }

        // 3. 切换到入口块，把函数参数写入各自的栈槽
        self.builder.switch_to_block(entry_blk);
        let arg_places = params::argument_places(self.tcx, body);
        let mut pi = 0;
        if sret {
            self.sret_ptr = Some(entry_params[0]);
            pi = 1;
        }
        // spread_arg 先映射为元组字段，再逐参数消费同一份 FnAbi 计划。
        // ZST 仍占逻辑位置但不占载体槽；禁止以载体耗尽为由静默跳过实参。
        if !self.naked {
            if arg_places.len() + usize::from(self.requires_caller_location)
                != self.own_boundary.params.len()
            {
                return Err(ForgeError::Message(
                    "MIR/FnAbi logical argument count mismatch".into(),
                ));
            }
            for (index, place) in arg_places.iter().enumerate() {
                let plan = self.own_boundary.params[index].clone();
                let count = plan.slots().len();
                let values = entry_params.get(pi..pi + count).ok_or_else(|| {
                    ForgeError::Message("entry ABI carrier count mismatch".into())
                })?;
                let addr = if matches!(
                    plan.passing,
                    crate::abi::params::Passing::UnsizedIndirect { .. }
                ) {
                    if !place.projection.is_empty() {
                        return Err(ForgeError::Message(
                            "unsized argument cannot be a spread tuple field".into(),
                        ));
                    }
                    self.locals[&place.local].addr
                } else {
                    self.place_addr(place)
                };
                self.receive_parameter(addr, &plan, values, true)?;
                pi += count;
            }
            if self.requires_caller_location {
                self.caller_location = Some(entry_params[pi]);
                pi += 1;
            }
            if pi != entry_params.len() {
                return Err(ForgeError::Message("unconsumed entry ABI carriers".into()));
            }
        }

        // 4. 翻译基本块——仅遍历可达块（WA-24：const 判别折叠使部分 MIR
        // 块不可达，如 UbChecks=false 时 precondition_check 调用块 bb10；
        // 若仍 lower 不可达块，其调用引用 core rlib 缺失符号 → LNK2019）。
        // 可达性 BFS 复用 const-fold 判定：Goto/SwitchInt(折叠)/Call/Assert 的
        // 后继块。
        let reachable = self.reachable_blocks()?;
        for (bb_idx, bb_data) in body.basic_blocks.iter().enumerate() {
            let bb = mir::BasicBlock::from_usize(bb_idx);
            if !reachable.contains(&bb) {
                if crate::trace::trace_enabled("BLOCK", self.compilation.traces()) {
                    eprintln!("[forge] skip unreachable bb{bb_idx}");
                }
                continue;
            }
            let block_id = self.blocks[&bb];
            if crate::trace::trace_enabled("BLOCK", self.compilation.traces()) {
                eprintln!("[forge] lower block bb{bb_idx} -> {:?}", block_id);
            }
            self.builder.switch_to_block(block_id);

            let mut terminated = false;
            for stmt in &bb_data.statements {
                if self.statement_is_uninhabited(stmt)? {
                    self.builder.unreachable();
                    terminated = true;
                    break;
                }
                // 内联 MIR 也可来自其他文件；文件/行/列一起传入，未知位置清空。
                self.builder
                    .set_current_loc(Some(crate::source_location::from_source_info(
                        self.tcx,
                        stmt.source_info,
                    )?));
                // A4：错误增强——附函数名 + bb 序号 + 语句 Debug（否则深层
                // lowering 的裸错误无法定位到具体 MIR 语句）。
                self.lower_statement(stmt).map_err(|e| {
                    ForgeError::Message(format!(
                        "{} bb{bb_idx}: {} [stmt: {stmt:?}]",
                        self.fn_name, e
                    ))
                })?;
            }
            if terminated {
                continue;
            }

            // 调用和返回通常是 terminator，不能沿用上一 statement 的位置。
            self.builder
                .set_current_loc(Some(crate::source_location::from_source_info(
                    self.tcx,
                    bb_data.terminator().source_info,
                )?));
            if crate::trace::trace_enabled("TERM", self.compilation.traces()) {
                eprintln!(
                    "[forge] term in bb{}: {:?}",
                    block_id.index(),
                    bb_data.terminator().kind
                );
            }
            match &bb_data.terminator().kind {
                TerminatorKind::Return => {
                    let ret_local = mir::Local::from_usize(0);
                    if self.locals.contains_key(&ret_local) {
                        let ret_ty = body.local_decls[ret_local].ty;
                        let sz = layout_bytes(self.tcx, ret_ty);
                        let slot = &self.locals[&ret_local];
                        let base = slot.addr;
                        // **`()`/ZST 返回：什么都不返**。此前落到下面 `load_local + ret(&[val])`
                        // 两支：IR 里先是 `Load` 一个 `TypeId(0)`（void 没有大小 ⇒ 校验报
                        // "loadable type with nonzero size"），再是 `Ret` 带 1 个值而签名要 0 个
                        //（`ReturnTypeMismatch`）。实测触发点：`core::intrinsics::cold_path`
                        // （`-Coverflow-checks=on` 的 panic 冷路径必经）⇒ 后端直接 Internal error。
                        if sz == 0 {
                            self.builder.ret(&[]);
                        } else if let Some(rp) = self.sret_ptr {
                            self.copy_bytes(rp, base, u64::from(sz))?;
                            self.builder.ret(&[]);
                        } else {
                            let plan = self.own_boundary.result.clone();
                            let values =
                                self.pack_parameter(params::Argument::sized(base), &plan)?;
                            self.builder.ret(&values);
                        }
                    } else {
                        self.builder.ret(&[]);
                    }
                }
                // 循环展开提示不改变 CFG 目标；当前优化管线没有对应提示接口。
                TerminatorKind::Goto {
                    target,
                    loop_hint_attrs: _,
                } => {
                    let tgt = self.blocks[target];
                    self.builder.jump(tgt, &[]);
                }
                TerminatorKind::SwitchInt { discr, targets } => {
                    // WA-24：const 判别折叠——判别本身是编译期常量（含
                    // UbChecks 的 RuntimeChecks）时只生成目标分支的 jump，
                    // 跳过不可达分支。slice_iter_sum 实证：`switchInt(UbChecks)
                    // -> [0: bb11, otherwise: bb10]`（UbChecks = core::intrinsics::
                    // ub_checks 的 const 求值，runtime 语义恒 false，rvalue.rs 的
                    // RuntimeChecks → iconst(0)）若两分支都生成，bb10 的
                    // `unchecked_sub::precondition_check` 调用引用 core rlib（LLVM
                    // 预编译）缺失符号 → LNK2019；对齐 rustc 官方 PR #122282
                    // （非标准后端消除 UbCheck 分支）。仅折叠"判别本身是 const"
                    // 的 switchInt——枚举判别（lower_switch_discr 的 Adt 分支读
                    // 运行时 discriminant）不受影响。
                    let const_discr = self.const_switch_discr(discr);
                    if let Some(discr_val) = const_discr {
                        let tgt = targets
                            .iter()
                            .find(|&(v, _)| v as i128 == discr_val)
                            .map(|(_, bb)| bb)
                            .unwrap_or_else(|| targets.otherwise());
                        if crate::trace::trace_enabled("TERM", self.compilation.traces()) {
                            eprintln!(
                                "[forge] switchInt const fold: discr={discr_val} -> bb{}",
                                tgt.index()
                            );
                        }
                        let tgt_blk = self.blocks[&tgt];
                        self.builder.jump(tgt_blk, &[]);
                    } else {
                        if crate::trace::trace_enabled("TERM", self.compilation.traces()) {
                            let mir_ty = discr.ty(&self.body.local_decls, self.tcx);
                            eprintln!(
                                "[forge] SWITCH discr={discr:?} ty={mir_ty} cases={:?}",
                                targets.iter().collect::<Vec<_>>()
                            );
                        }
                        let discr_val = self.lower_switch_discr(discr)?;
                        // 判别类型决定有效位宽；不能由 case 集合猜测并裁剪输入。
                        let otherwise = targets.otherwise();
                        let targets_vec: Vec<_> = targets.iter().collect();

                        if targets_vec.len() == 1 && targets_vec[0].0 == 0 {
                            // 布尔条件：switchInt(_1) -> [0: false_bb, otherwise: true_bb]
                            let false_blk = self.blocks[&targets_vec[0].1];
                            let true_blk = self.blocks[&otherwise];
                            self.builder
                                .branch(discr_val, true_blk, &[], false_blk, &[]);
                        } else {
                            // 通用 case：if-else 链。每个 case 独立重新 lower discr 与
                            // 常量（等价手工分支链）——discr_val 若跨比较块复用同一
                            // XReg，其长活区间与多个 case 常量的 XReg 在 regalloc 中
                            // 冲突（常量 XReg 重叠分配 → 运行时比较错乱）。
                            let mut cur_blk = block_id;
                            // case 常量必须与**判别值的 IR 类型**一致：`icmp` 要求两侧同类型，
                            // 而判别值可能是 i8/i16/i32/i64（`switchInt` 的判别类型 = MIR
                            // 操作数类型）。此前恒用 `constant(value as i32)` ⇒
                            // `icmp eq i8 %disc, i32 7` 这种非法 IR（v27 M6 实测：
                            // `let mut b = [0u8; 4]; b[0] = 7; if b[0] == 7 { … }` —— rustc
                            // 把这条比较优化成 `switchInt(copy _2) -> [7: …]`，
                            // `-O` 下 verifier 直接拒绝）。
                            let discr_mir_ty = discr.ty(&self.body.local_decls, self.tcx);
                            let discr_mir_ty = if matches!(discr_mir_ty.kind(), ty::TyKind::Adt(adt, _) if adt.is_enum())
                            {
                                discr_mir_ty.discriminant_ty(self.tcx)
                            } else {
                                discr_mir_ty
                            };
                            let case_ty =
                                map_type(discr_mir_ty, self.tcx, self.builder.type_ctx())?;
                            // **窄的有符号判别**（`Ordering` 等 `repr(i8)` 枚举）：
                            // i8 的 -1 在寄存器里是 0xFF，而 A64 的 `CMPIMMW` 是 32 位
                            // 比较（常量 -1 ⇒ 0xFFFF_FFFF）⇒ 0xFF ≠ 0xFFFF_FFFF，
                            // `matches!(3.cmp(&7), Ordering::Less)` 在 -O0 恒假
                            //（实测 exit 5 vs 7）。统一提升到 i64 再用六十四位比较。
                            let narrow_signed = matches!(case_ty, TypeId::I8 | TypeId::I16)
                                && discr_mir_ty.is_signed();
                            for &(value, tgt_bb) in &targets_vec {
                                self.builder.switch_to_block(cur_blk);
                                let d = self.lower_switch_discr(discr)?;
                                let (d, const_val) = if narrow_signed {
                                    let d = self.builder.sextend(d, TypeId::I64);
                                    let w = if matches!(case_ty, TypeId::I8) { 8 } else { 16 };
                                    let mask = (1u128 << w) - 1;
                                    let low = value & mask;
                                    let sv = if w == 8 {
                                        (low as u8 as i8) as i64
                                    } else {
                                        (low as u16 as i16) as i64
                                    };
                                    (d, self.builder.const_int(sv as i128, TypeId::I64))
                                } else if matches!(case_ty, TypeId::I8 | TypeId::I16) {
                                    // 窄无符号 case 的最高位不能在机器比较中被常量
                                    // 符号扩展（例如 u8 193 不能变为 32 位 -63）。
                                    let d = self.builder.uextend(d, TypeId::I32);
                                    (d, self.builder.const_int(value as i128, TypeId::I32))
                                } else {
                                    (d, self.builder.const_int(value as i128, case_ty))
                                };
                                let eq = self.builder.icmp(IntCC::Eq, d, const_val);
                                let tgt_blk = self.blocks[&tgt_bb];
                                let next_blk = self.builder.create_block();
                                // create_block() auto-switches cur_block, switch back
                                self.builder.switch_to_block(cur_blk);
                                self.builder.branch(eq, tgt_blk, &[], next_blk, &[]);
                                cur_blk = next_blk;
                            }
                            let otherwise_blk = self.blocks[&otherwise];
                            self.builder.switch_to_block(cur_blk);
                            self.builder.jump(otherwise_blk, &[]);
                        }
                    }
                }
                TerminatorKind::Call {
                    func,
                    args,
                    destination,
                    target,
                    ..
                } => {
                    // MIR 调用目的地可以是字段/解引用，结果布局必须取投影后的类型。
                    // 内联内建不是 ABI 调用。volatile 必须在聚合参数拆分、sret 和
                    // 宽整数返回分类之前消费原始 MIR 操作数及目的地。
                    if let Operand::Constant(c) = func
                        && let ty::TyKind::FnDef(id, substs) = c.const_.ty().kind()
                        && let Some(intr) = self.tcx.intrinsic(*id)
                        && matches!(
                            intr.name.as_str(),
                            "volatile_load"
                                | "volatile_store"
                                | "unaligned_volatile_load"
                                | "unaligned_volatile_store"
                        )
                    {
                        let operands: Vec<_> = args.iter().map(|arg| arg.node.clone()).collect();
                        self.lower_volatile(
                            intr.name.as_str(),
                            substs.skip_binder().type_at(0),
                            &operands,
                            destination,
                        )?;
                        if let Some(target) = target {
                            self.builder.jump(self.blocks[target], &[]);
                        } else {
                            self.builder.unreachable();
                        }
                        continue;
                    }
                    let arg_ops: Vec<_> = args.iter().map(|arg| arg.node.clone()).collect();
                    // 内联内建没有机器调用边界，必须先处理，避免把其元组／SIMD
                    // 输入误送给 FnAbi 参数计划。
                    if self.lower_inline_call(
                        func,
                        &arg_ops,
                        destination,
                        bb_data.terminator().source_info,
                        block_id,
                    )? {
                        if let Some(target) = target {
                            self.builder.jump(self.blocks[target], &[]);
                        } else {
                            self.builder.unreachable();
                        }
                        continue;
                    }
                    let sig = crate::abi::params::callee_signature(
                        self.tcx,
                        func.ty(&body.local_decls, self.tcx),
                    )?;
                    let extras: Vec<_> = if sig.skip_binder().c_variadic() {
                        arg_ops
                            .iter()
                            .skip(sig.skip_binder().inputs().len())
                            .map(|op| op.ty(&body.local_decls, self.tcx))
                            .collect()
                    } else {
                        vec![]
                    };
                    let boundary = crate::abi::params::call(
                        self.tcx,
                        self.compilation,
                        func,
                        body,
                        &extras,
                        self.builder.type_ctx(),
                    )?;
                    let callee_sret = matches!(
                        boundary.result.passing,
                        crate::abi::params::Passing::Indirect { .. }
                    );
                    let mut logical = self.expanded_call_arguments(func, &arg_ops)?;
                    let instance = crate::abi::callee_instance(self.tcx, func);
                    let virtual_table = if instance
                        .is_some_and(|i| matches!(i.def, ty::InstanceKind::Virtual(..)))
                    {
                        let (data, table) = self.virtual_receiver(&arg_ops[0])?;
                        let addr = storage::allocate_object(
                            &mut self.builder,
                            self.tcx.data_layout.pointer_size().bytes(),
                            self.tcx.data_layout.pointer_align().bytes(),
                        )?;
                        self.builder.store(data, addr);
                        logical[0] = params::Argument::sized(addr);
                        Some(table)
                    } else {
                        None
                    };
                    if let Some(instance) = instance {
                        self.append_caller_location(
                            &instance,
                            bb_data.terminator().source_info,
                            &mut logical,
                        )?;
                    }
                    let result = callee_sret.then(|| self.place_addr(destination));
                    let params::PreparedCall {
                        args,
                        attrs: result_attrs,
                        returns: ret_tys,
                        site,
                    } = self.prepare_call(&boundary, &logical, result)?;

                    let results: Vec<Value> = if let Operand::Constant(constant) = func {
                        let fty = constant.const_.ty();
                        if let ty::TyKind::FnDef(def_id, substs) = fty.kind() {
                            {
                                // 直接调用：解析 FnDef → instance → 符号名 → FuncRef 序号。
                                // 跨 crate 函数（core/alloc 泛型）在符号表注册后，链接器
                                // 与同一模块内编译出的该函数实例重定位一致。
                                // 优先 try_resolve 完整单态化（trait 方法等部分替换的
                                // substs 会导致 symbol_name_for_instance 断言 panic）
                                let resolved = crate::abi::callee_instance(self.tcx, func);
                                if crate::trace::trace_enabled("SUBSTS", self.compilation.traces())
                                {
                                    eprintln!(
                                        "[forge] call {def_id:?} substs={substs:?} resolved={}",
                                        resolved.is_some()
                                    );
                                }
                                let instance = resolved.unwrap_or_else(|| {
                                    ty::Instance::new_raw(*def_id, substs.skip_binder())
                                });
                                // 虚方法（<dyn Trait as Trait>::method）：从 receiver
                                // 的 fat pointer 加载 vtable，按槽索引间接调用。
                                // vtable 布局：receiver 是 (数据指针, vtable 指针) 双字；
                                // 公共槽依次为 drop_in_place/size/align；Virtual 的 idx
                                // 已包含这些槽，不能再次增加方法区偏移。
                                if let ty::InstanceKind::Virtual(_, idx) = instance.def {
                                    // FnAbi 的虚方法 receiver 已变为薄指针。vtable 从
                                    // 原始逻辑 receiver 读取，不从物理参数序号反推。
                                    let vtable = virtual_table.ok_or_else(|| {
                                        ForgeError::Message("virtual call lacks vtable".into())
                                    })?;
                                    // vtable 槽：rustc 的 idx 是绝对索引（含
                                    // drop_in_place/size/align 公共槽偏移），直接用
                                    let slot_addr = self.byte_offset(
                                        vtable,
                                        idx as u64 * self.tcx.data_layout.pointer_size().bytes(),
                                    );
                                    // 方法指针**本身是地址** ⇒ 按 `ptr` 读；按 i64 读会让
                                    // 间接调用的 callee 不是指针（`CallInvalidTarget`）。
                                    let fn_ptr = self.builder.load(slot_addr, TypeId::PTR);
                                    self.builder.call_indirect_with_site(
                                        fn_ptr,
                                        &args,
                                        &ret_tys,
                                        &result_attrs,
                                        site,
                                    )
                                } else {
                                    // 约定已由 boundary 解析；直接、虚方法与函数指针
                                    // 共用同一投影，不能在此另建仅检查直接调用的白名单。
                                    let sym = symbol_name_for_instance(
                                        self.tcx,
                                        &instance,
                                        self.compilation.traces(),
                                    );
                                    self.referenced.push((sym.clone(), instance));
                                    if crate::trace::trace_enabled(
                                        "CALL",
                                        self.compilation.traces(),
                                    ) {
                                        // v27 M5：mangled 符号会被截断/难读 ⇒ 同时打印
                                        // **可读的 def path**（与 `=== IR dump: … ===` 同名）。
                                        eprintln!(
                                            "[forge] CALLSYM {} -> {}",
                                            self.fn_name,
                                            crate::trace::def_path(self.tcx, instance.def_id())
                                        );
                                    }
                                    let fr = self.func_refs.intern(&sym);
                                    self.builder.call_with_site(
                                        FuncRef::new(fr),
                                        &args,
                                        &ret_tys,
                                        &result_attrs,
                                        site,
                                    )
                                }
                            }
                        } else {
                            let func_val = match self.fn_item_addr_operand(func, body)? {
                                Some(v) => v,
                                None => self.lower_operand(func)?,
                            };
                            // 被调者是**地址**：IR 要求 `ptr`（verifier `CallInvalidTarget`）。
                            // 指针值在本后端按整数宽度走（见 `LowerCtx::ptr_operand`），
                            // `&dyn T` 的方法指针正是从 vtable 槽 `load i64` 出来的。
                            let callee = self.ptr_operand(func_val);
                            self.builder.call_indirect_with_site(
                                callee,
                                &args,
                                &ret_tys,
                                &result_attrs,
                                site,
                            )
                        }
                    } else {
                        let func_val = match self.fn_item_addr_operand(func, body)? {
                            Some(v) => v,
                            None => self.lower_operand(func)?,
                        };
                        // 同上：间接调用前把被调者转成 `ptr`。
                        let callee = self.ptr_operand(func_val);
                        self.builder.call_indirect_with_site(
                            callee,
                            &args,
                            &ret_tys,
                            &result_attrs,
                            site,
                        )
                    };

                    if !results.is_empty() {
                        let base = self.place_addr(destination);
                        self.receive_parameter(base, &boundary.result, &results, true)?;
                    }

                    if let Some(target_bb) = target {
                        let tgt = self.blocks[target_bb];
                        self.builder.jump(tgt, &[]);
                    } else {
                        // diverging call（被调函数 `-> !` 不返回）：后续不可达，
                        // 必须显式发 unreachable，否则当前块无终结符（finish 断言）
                        self.builder.unreachable();
                    }
                }
                TerminatorKind::Unreachable => {
                    self.builder.unreachable();
                }
                TerminatorKind::Assert {
                    cond,
                    expected,
                    target,
                    msg,
                    ..
                } => {
                    self.lower_assert(
                        cond,
                        *expected,
                        msg,
                        *target,
                        bb_data.terminator().source_info,
                    )?;
                }
                TerminatorKind::Yield { .. } => {
                    self.builder.unreachable();
                }
                TerminatorKind::Drop { place, target, .. } => {
                    self.lower_drop(place, *target, bb_data.terminator().source_info)?;
                }
                TerminatorKind::InlineAsm {
                    template,
                    operands,
                    options,
                    targets,
                    ..
                } => {
                    // 这个 nightly 的 MIR `InlineAsm` **没有** `clobber_abi` 字段——它在 MIR
                    // 构建期就被展开成具体的 `Out` 操作数（`place: None`）⇒ 由下面的
                    // "纯 clobber 槽"路径处理（v27 S4）。
                    // v27 M2.5：**文本重建**——寄存器类占位符写成 `{槽序号}`（后端替换成挑中的物理
                    // 寄存器名），`const`/`sym` 占位符**就地换成字面文本**（S3；格式化内核见
                    // `global_asm::const_text`，与 `global_asm!` 同一处实现）。
                    // **文本重建**：寄存器类与 `sym` 类占位符写成 `{槽序号}`（后端替换成
                    // 挑中的物理寄存器名）；`const` 占位符**就地换成字面文本**（S3；格式化内核
                    // 见 `global_asm::const_text`，与 `global_asm!` 同一处实现）。
                    // **`label` 操作数**（v27 M6-94）：rustc 的 `label` 指向 MIR 基本块
                    // （`targets[target_index]`）。文本里写一个**唯一名字**，同时把
                    // (名字 → 目标 IR Block) 写进 AsmBr 的 CFG 出口。汇编器保留块身份，
                    // 编码器随后用 `use_label_at` 按目标布局计算相对位移；这里不乘分支单位，
                    // 也不把块编号按 32/64 位目标指针类型转换。
                    //
                    // 名字前缀 + 操作数序号保证唯一（同一 asm 里多个 label 不撞）。
                    let mut asm_labels: Vec<Option<(String, Block)>> = vec![None; operands.len()];
                    for (i, op) in operands.iter().enumerate() {
                        if let rustc_middle::mir::InlineAsmOperand::Label { target_index } = op {
                            let Some(bb) = targets.get(*target_index) else {
                                return Err(ForgeError::Message(format!(
                                    "内联 asm 的 label 操作数 #{i} 指向 targets[{target_index}]，\
                                     但该终结符只有 {} 个 target",
                                    targets.len()
                                )));
                            };
                            let Some(ir_blk) = self.blocks.get(bb) else {
                                return Err(ForgeError::Message(format!(
                                    "内联 asm 的 label 操作数 #{i} 指向不可达块 {bb:?}\
                                     （该块没有 IR 落点）"
                                )));
                            };
                            asm_labels[i] = Some((format!("__forge_asm_label_{i}"), *ir_blk));
                        }
                    }
                    let mut reg_ord: Vec<Option<usize>> = vec![None; operands.len()];
                    let mut next_ord = 0usize;
                    for (i, op) in operands.iter().enumerate() {
                        if matches!(
                            op,
                            rustc_middle::mir::InlineAsmOperand::In { .. }
                                | rustc_middle::mir::InlineAsmOperand::Out { .. }
                                | rustc_middle::mir::InlineAsmOperand::InOut { .. }
                                // `sym` 走**寄存器承载地址**（见下面约束循环的说明）。
                                | rustc_middle::mir::InlineAsmOperand::SymFn { .. }
                                | rustc_middle::mir::InlineAsmOperand::SymStatic { .. }
                        ) {
                            reg_ord[i] = Some(next_ord);
                            next_ord += 1;
                        }
                    }
                    let mut text = String::new();
                    let mut template_ok = true;
                    for piece in template.iter() {
                        match piece {
                            rustc_ast::InlineAsmTemplatePiece::String(s) => {
                                // rustc已解析作者的字面大括号；再次编码，避免后端把寄存器列表
                                // 的大括号误认成值占位符（各目标共用同一模板协议）。
                                for ch in s.chars() {
                                    if matches!(ch, '{' | '}') {
                                        text.push(ch);
                                    }
                                    text.push(ch);
                                }
                            }
                            rustc_ast::InlineAsmTemplatePiece::Placeholder {
                                operand_idx,
                                modifier,
                                ..
                            } => {
                                // 子寄存器修饰决定真实汇编拼写，不能丢掉后改用全宽寄存器。
                                let idx = *operand_idx;
                                match reg_ord[idx] {
                                    Some(ord) => {
                                        // 手工拼 `{序}`：`format!` 的字面大括号在模板化生成里太容易出错。
                                        text.push('{');
                                        text.push_str(&ord.to_string());
                                        if let Some(modifier) = modifier {
                                            text.push(':');
                                            text.push(*modifier);
                                        }
                                        text.push('}');
                                    }
                                    None => {
                                        if let Some((name, _)) = &asm_labels[idx] {
                                            text.push_str(name);
                                        } else {
                                            match &operands[idx] {
                                                rustc_middle::mir::InlineAsmOperand::Const {
                                                    value,
                                                } => {
                                                    let cv = value
                                                .const_
                                                .eval(
                                                    self.tcx,
                                                    rustc_middle::ty::TypingEnv::fully_monomorphized(),
                                                    rustc_span::DUMMY_SP,
                                                )
                                                // 缺口守卫要求同一 ID 在源码里**恰好一处**；`const` 求值失败
                                                // 不是能力缺口，用普通消息。
                                                .map_err(|e| {
                                                    ForgeError::Message(format!(
                                                        "内联 asm 的 `const` 求值失败：{e:?}"
                                                    ))
                                                })?;
                                                    let rustc_middle::mir::ConstValue::Scalar(
                                                        rustc_middle::mir::interpret::Scalar::Int(
                                                            i,
                                                        ),
                                                    ) = cv
                                                    else {
                                                        return Err(ForgeError::Message(
                                                    "内联 asm 的 `const` 不是整数标量（仅支持整数常量）"
                                                        .to_string(),
                                                ));
                                                    };
                                                    let signed = value.const_.ty().is_signed();
                                                    let lit = crate::global_asm::scalar_text(
                                                        signed,
                                                        i.to_bits(i.size()),
                                                        i.size().bits() as u32,
                                                    );
                                                    text.push_str(&lit);
                                                }
                                                _ => template_ok = false,
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // 块注释中的占位符不生成寄存器拼写，修饰符因而不影响机器语义。
                    // 约束和输入输出仍保留，禁止把编译屏障删为普通赋值或忽略真实指令修饰。
                    text = machine::assembler::mask_block_comments(&text)
                        .map_err(|error| ForgeError::Message(error.to_string()))?;

                    // 前端保留源标量类型；载体宽度由后端的目标寄存器能力决定。
                    // 不把指针宽度或宿主 usize 当作整数寄存器宽度。
                    let reg_suffix = inline_asm::reg_suffix;
                    let mut ok =
                        // v27 S4：`options(noreturn)` 现在**支持**（此前一票否决）。它不改变汇编文本，
        // 只改落点：没有 fallthrough，当前块必须以 `unreachable` 收尾（见下面的发射段）。
        template_ok;
                    let mut constraints: Vec<String> = Vec::new();
                    let mut in_vals: Vec<Value> = Vec::new();
                    let mut out_tys: Vec<TypeId> = Vec::new();
                    // 无目的地的 Out 只声明 clobber；InOut 则仍有一个被丢弃的输出。
                    let mut out_places: Vec<Option<rustc_middle::mir::Place<'tcx>>> = Vec::new();
                    for op in operands.iter() {
                        match op {
                            rustc_middle::mir::InlineAsmOperand::In { reg, value } => {
                                let ty = value.ty(&self.body.local_decls, self.tcx);
                                match (reg_suffix(reg), self.asm_scalar_type(ty).is_some()) {
                                    (Some(sfx), true) => {
                                        constraints.push(format!("i,{sfx}"));
                                        in_vals.push(self.lower_operand(value)?);
                                    }
                                    _ => ok = false,
                                }
                            }
                            rustc_middle::mir::InlineAsmOperand::Out { reg, place, .. } => {
                                // `place: None` = **纯 clobber**（`out(reg) _` 与 `clobber_abi`
                                // 展开出来的那些）：不产物值，只要把该寄存器记为被破坏。
                                if place.is_none() {
                                    match reg_suffix(reg) {
                                        Some(sfx) => constraints.push(format!("c,{sfx}")),
                                        None => ok = false,
                                    }
                                    continue;
                                }
                                let ty = place.unwrap().ty(&self.body.local_decls, self.tcx).ty;
                                match (reg_suffix(reg), self.asm_scalar_type(ty)) {
                                    (Some(sfx), Some(ir_ty)) => {
                                        constraints.push(format!("o,{sfx}"));
                                        out_tys.push(ir_ty);
                                        out_places.push(*place);
                                    }
                                    _ => ok = false,
                                }
                            }
                            rustc_middle::mir::InlineAsmOperand::InOut {
                                reg,
                                in_value,
                                out_place,
                                ..
                            } => {
                                let ity = in_value.ty(&self.body.local_decls, self.tcx);
                                let ty = out_place
                                    .map(|p| p.ty(&self.body.local_decls, self.tcx).ty)
                                    .unwrap_or(ity);
                                let scalar = self.asm_scalar_type(ty).is_some()
                                    && self.asm_scalar_type(ity).is_some()
                                    && layout_bytes(self.tcx, ty) == layout_bytes(self.tcx, ity);
                                match (reg_suffix(reg), scalar) {
                                    (Some(sfx), true) => {
                                        constraints.push(format!("io,{sfx}"));
                                        in_vals.push(self.lower_operand(in_value)?);
                                        out_tys.push(map_type(
                                            ty,
                                            self.tcx,
                                            self.builder.type_ctx(),
                                        )?);
                                        out_places.push(*out_place);
                                    }
                                    _ => ok = false,
                                }
                            }
                            // **`sym`（函数/静态）**（v27 M6-93）：本谱汇编器只吃寄存器/数值
                            // 操作数，符号文本无法表达 ⇒ 把**符号地址**物化成一个值、以
                            // 普通输入寄存器承载，模板占位符就是那个寄存器。
                            //
                            // 语义边界（务必如实告知使用者）：模板必须把 `{n}` 当**寄存器**用
                            // （`call {0}` / `jmp {0}` / `mov {0}, {1}` / `[…{0}…]` 均正确）；
                            // 把 sym 当**字面符号**的写法（如 `[rip + {0}]`、`offset {0}`）会被
                            // 本谱汇编器拒绝 ⇒ 编译期明确报错（fail-closed，不会静默错码）。
                            rustc_middle::mir::InlineAsmOperand::SymFn { value } => {
                                let operand = Operand::Constant((*value).clone());
                                constraints.push("i,g".to_string());
                                in_vals.push(self.lower_operand(&operand)?);
                            }
                            rustc_middle::mir::InlineAsmOperand::SymStatic { def_id } => {
                                constraints.push("i,g".to_string());
                                in_vals.push(self.static_addr_value(*def_id));
                            }
                            // S3：`const` 已在文本重建阶段就地替换成字面文本 ⇒ 这里不贡献操作数/结果。
                            rustc_middle::mir::InlineAsmOperand::Const { .. } => {}
                            // v27 M6-94：`label` 只贡献**文本标签名** + 外部标签表项
                            // （已由文本重建阶段写进 `text`/`asm_labels`）⇒ 不贡献约束/操作数。
                            rustc_middle::mir::InlineAsmOperand::Label { .. } => {}
                        }
                    }
                    if ok {
                        // 标签与正常出口都在 IR CFG 中；不可在汇编后统一搬出输出，
                        // 因为目标分支会跳过那段代码；有输出时为每条边建立捕获及写回块。
                        let label_pairs: Vec<_> = asm_labels
                            .iter()
                            .flatten()
                            .map(|(n, v)| (n.as_str(), *v, &[][..]))
                            .collect();
                        if !label_pairs.is_empty() {
                            if !out_tys.is_empty() {
                                let fallthrough =
                                    if options.contains(rustc_ast::InlineAsmOptions::NORETURN) {
                                        None
                                    } else {
                                        targets.first().map(|t| self.blocks[t])
                                    };
                                self.lower_asm_outputs(
                                    &constraints.join(";"),
                                    &text,
                                    &in_vals,
                                    &out_tys,
                                    &out_places,
                                    fallthrough,
                                    &label_pairs,
                                );
                                continue;
                            }
                            let fallthrough =
                                if options.contains(rustc_ast::InlineAsmOptions::NORETURN) {
                                    None
                                } else {
                                    targets.first().map(|t| (self.blocks[t], &[][..]))
                                };
                            self.builder.asm_br(
                                &constraints.join(";"),
                                &text,
                                &in_vals,
                                fallthrough,
                                &label_pairs,
                            );
                            continue;
                        }
                        let results = self.builder.inline_asm_with(
                            &constraints.join(";"),
                            &text,
                            &in_vals,
                            &out_tys,
                        );
                        for (place, v) in out_places.iter().zip(results) {
                            if let Some(p) = place {
                                self.store_place(p, v);
                            }
                        }
                        // **没有 fallthrough 的一律 `unreachable`**：`options(noreturn)` 是显式声明，
                        // 而 `#[unsafe(naked)]` 的 `naked_asm!` 在 MIR 里是 **options() 为空 +
                        // `targets` 空**（rustc 的约定：`targets` 非空 ⇔ 有落点）⇒ 只看 NORETURN
                        // 会让裸函数收尾时"块没有终结符"（v27 M5 实测的内部错误）。
                        if options.contains(rustc_ast::InlineAsmOptions::NORETURN)
                            || targets.is_empty()
                        {
                            // v27 S4：`options(noreturn)` —— 汇编不返回 ⇒ 没有 fallthrough
                            // （rustc 侧 `targets` 为空），当前块**必须**以 unreachable 收尾，
                            // 否则 finish 断言报"块无终结符"。
                            self.builder.unreachable();
                        } else if let Some(t) = targets.first() {
                            let tgt = self.blocks[t];
                            self.builder.jump(tgt, &[]);
                        }
                    } else {
                        // 不支持的形态：**明确拒绝**（M2 的 fail-closed 保留）。
                        let excerpt: String = template
                            .iter()
                            .map(|piece| match piece {
                                rustc_ast::InlineAsmTemplatePiece::String(s) => s.as_ref(),
                                rustc_ast::InlineAsmTemplatePiece::Placeholder { .. } => "{…}",
                            })
                            .collect::<Vec<_>>()
                            .join("")
                            .chars()
                            .take(64)
                            .collect();
                        return Err(ForgeError::from(code_forge::ir::inline_asm_gap(format!(
                            "内联 asm! 尚未支持（首个片段：{excerpt:?}）"
                        ))));
                    }
                }
                other => {
                    // 兜底**不再静默发 unreachable**（v27 M2）：未知/未接的终结符一律明确
                    // 拒绝。静默 `unreachable` 会让"没实现"看起来像"程序自己不可达"——
                    // 上面的 `InlineAsm` 就是这么被藏了很久。
                    return Err(ForgeError::from(IrError::capability(
                        "MIR_TERMINATOR",
                        format!("终结符 {other:?} 尚未支持"),
                    )));
                }
            }
        }

        let ret_attrs = if self.own_sret {
            vec![]
        } else {
            self.own_boundary
                .result
                .slots()
                .into_iter()
                .map(|(_, attrs)| attrs)
                .collect()
        };
        let mut function = self.builder.finish().map_err(ForgeError::from)?;
        function.ret_attrs = ret_attrs;
        Ok(function)
    }
    /// **符号地址值**：登记隐藏全局符号 + `GlobalAddr`（对象层用 `abs64` 重定位填地址）。
    ///
    /// 与函数指针常量（`GlobalAlloc::Function`）、`asm!` 的 `sym` 操作数共用一条路：
    /// 符号表里只有"符号名"，地址由链接器/重定位决定（v27 M6-93）。
    pub(crate) fn symbol_addr_value(&mut self, sym: &str) -> Value {
        let g = self.func_refs.intern_global_named(sym);
        self.builder.global_addr(GlobalId::new(g))
    }
    /// 函数项/函数指针常量的地址值（符号名 = 该实例的 mangled 名）。
    pub(crate) fn fn_addr_value(&mut self, instance: &Instance<'tcx>) -> Value {
        // 函数项、重化指针及常量函数地址统一使用可编译的后备身份。
        let instance = crate::abi::body_instance(self.tcx, *instance);
        let sym = symbol_name_for_instance(self.tcx, &instance, self.compilation.traces());
        // 所有函数地址都登记代码依赖，包含重化及闭包适配器实例。
        self.referenced.push((sym.clone(), instance));
        self.symbol_addr_value(&sym)
    }
    /// 调用目标操作数是**函数项**（零大小 `FnDef` 类型）时，把它的值落成符号地址。
    ///
    /// MIR 里经 `*_1`（`&mut fn_item`）发起的调用（例如 core `sort_unstable` 把
    /// `&mut T::lt` 传给 `sort_unstable_by`）：`lower_operand` 对 place 会按 8 字节
    /// load，而函数项是 **ZST**（那份内存没有写入）⇒ 得到 0 ⇒ `blr 0`（实测
    /// `core::slice::sort` 小数组排序必现）。函数项的值就是函数地址，直接取符号。
    fn fn_item_addr_operand(
        &mut self,
        func: &Operand<'tcx>,
        body: &Body<'tcx>,
    ) -> Result<Option<Value>, ForgeError> {
        let fty = match func {
            Operand::Constant(c) => c.const_.ty(),
            Operand::Copy(place) | Operand::Move(place) => place.ty(body, self.tcx).ty,
            // RuntimeChecks 不是值（条件求值用）：不是函数项调用，交给间接路径。
            Operand::RuntimeChecks(_) => return Ok(None),
        };
        let ty::TyKind::FnDef(def_id, substs) = fty.kind() else {
            return Ok(None);
        };
        let Some(instance) = ty::Instance::try_resolve(
            self.tcx,
            ty::TypingEnv::fully_monomorphized(),
            *def_id,
            substs.skip_binder(),
        )
        .ok()
        .flatten() else {
            return Ok(None);
        };
        Ok(Some(self.fn_addr_value(&instance)))
    }

    /// 静态（`static`/`static mut`）的符号地址值。符号名规则与 `intern_const_data`
    /// 的 `GlobalAlloc::Static` 分支**同源**（同一个 mangling 入口），否则重定位指向
    /// 一个不存在的名字。
    pub(crate) fn static_addr_value(&mut self, def_id: rustc_hir::def_id::DefId) -> Value {
        let krate = if def_id.is_local() {
            rustc_hir::def_id::LOCAL_CRATE
        } else {
            def_id.krate
        };
        let sym = rustc_symbol_mangling::symbol_name_for_instance_in_crate(
            self.tcx,
            Instance::mono(self.tcx, def_id),
            krate,
        );
        self.symbol_addr_value(&sym)
    }
    /// 非枚举字段使用真实布局；枚举字段必须通过带 variant 的 place_field_offset。
    pub(crate) fn field_offset(&self, ty: Ty<'tcx>, idx: usize) -> Result<u64, ForgeError> {
        self.place_field_offset(ty, None, idx)
    }

    pub(crate) fn field_ty(&self, ty: Ty<'tcx>, idx: usize) -> Ty<'tcx> {
        match ty.kind() {
            ty::TyKind::Adt(def, substs) if def.is_struct() || def.is_union() => {
                def.non_enum_variant().fields.raw[idx]
                    .ty(self.tcx, *substs)
                    .skip_normalization()
            }

            ty::TyKind::Tuple(tys) => tys[idx],
            ty::TyKind::Array(elem, _) => *elem,
            _ => ty,
        }
    }
    pub(crate) fn pointee_ty(&self, ty: Ty<'tcx>) -> Ty<'tcx> {
        match ty.kind() {
            ty::TyKind::Pat(base, _) => self.pointee_ty(*base),
            ty::TyKind::Ref(_, inner, _) | ty::TyKind::RawPtr(inner, _) => *inner,
            _ => ty,
        }
    }
    pub(crate) fn elem_ty(&self, ty: Ty<'tcx>) -> Ty<'tcx> {
        match ty.kind() {
            ty::TyKind::Array(elem, _) | ty::TyKind::Slice(elem) => *elem,
            _ => ty,
        }
    }
}

pub(crate) fn symbol_name_for_instance<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: &Instance<'tcx>,
    traces: &crate::trace::TraceSnapshot,
) -> String {
    if crate::trace::trace_enabled("SYM", traces) {
        eprintln!("[forge] sym for {:?}", instance.def_id());
    }
    // 查询同时知道上游已实例化的符号和当前 crate 的本地副本。定义 crate 不是
    // 实例化 crate：强行使用前者会让两个依赖方的泛型/inline 副本导出同一个强符号。
    // 定义、调用、排序与去重必须共用这一身份来源。
    tcx.symbol_name(*instance).name.to_string()
}
