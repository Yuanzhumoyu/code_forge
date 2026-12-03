//! **内联汇编的降级期展开**（v27 M2.5/S1）。
//!
//! `InlineAsm`/`AsmBr` 的文本和约束在编译期确定，展开就在
//! 降级期做：把文本交给本 ISA 的汇编器（`CompileState::asm_parse`，由
//! `machine.assembler()` 传入），得到 `Vec<I>` 后连同与 vcode 平行的
//! `inst_ops`/`inst_clobbers` 推进当前虚拟块。
//!
//! 为什么单独成文件：`pipeline/lowering.rs` 有**规模棘轮**（上限 835 行），这段分支
//! ~40 行；按仓库纪律是**切文件**而不是抬上限。
//!
//! 文本怎么解析：`CompileState::new` 已把 `TypeStore` 快照放进 `ctx.type_store`
//! （v3 S3 的读路径优化），`Immediate::String` 经它取出 `&str`——**不需要**额外的
//! 字符串表通道（这是施工图里被实测推翻的一半）。

use crate::IrError;
use crate::machine::inst::MachineInst;
use crate::pipeline::compiler::CompileState;
use forge_ir::*;

use crate::machine::inline_asm::{AsmOperand, Role};

impl<I: MachineInst + 'static> CompileState<I> {
    fn asm_register_file(&self) -> &crate::machine::inline_asm::AsmRegisterFile {
        self.asm_registers
            .as_ref()
            .expect("asm function has a target register directory")
    }
    /// 若该指令是 `InlineAsm` 或 `AsmBr` ⇒ 展开并返回 `true`；
    /// 不是则返回 `false`。**不静默**：缺文本立即数 / 无汇编器 / 文本解析失败
    /// 都是明确的能力缺口（`[cap:INLINE_ASM]`）或使用错误（`Semantic`）。
    pub(crate) fn expand_inline_asm(
        &mut self,
        inst: &Instruction,
        dfg: &DataFlowGraph,
    ) -> Result<bool, IrError> {
        if inst.opcode == Opcode::AsmResult {
            self.capture_asm_result(inst, dfg)?;
            return Ok(true);
        }
        if !matches!(inst.opcode, Opcode::InlineAsm | Opcode::AsmBr) {
            return Ok(false);
        }
        // AsmBr 的输入与边参数分开。机器汇编只读输入，参数由选中边的跳板搬运。
        let branch_inst;
        let inst = if inst.opcode == Opcode::AsmBr {
            let mut raw = inst.clone();
            let [
                Immediate::String(_),
                Immediate::String(_),
                Immediate::Uint(inputs),
                Immediate::Uint(fallthrough),
                tail @ ..,
            ] = inst.immediates.as_slice()
            else {
                return Err(IrError::Semantic("invalid AsmBr encoding".into()));
            };
            if *fallthrough > 1
                || !tail.len().is_multiple_of(3)
                || (*fallthrough == 1 && tail.is_empty())
                || usize::try_from(*inputs).ok() != Some(inst.operands.len())
                || !inst.results.is_empty()
            {
                return Err(IrError::Semantic("invalid legalized AsmBr encoding".into()));
            }
            raw.operands.truncate(
                usize::try_from(*inputs)
                    .map_err(|_| IrError::Semantic("asm input count".into()))?,
            );
            raw.immediates.truncate(2);
            for (index, edge) in tail.as_chunks::<3>().0.iter().enumerate() {
                let [
                    Immediate::String(name),
                    Immediate::Block(target),
                    Immediate::Uint(0),
                ] = edge
                else {
                    return Err(IrError::Semantic(
                        "AsmBr edge arguments must be split before lowering".into(),
                    ));
                };
                if *fallthrough == 1 && index == 0 {
                    continue;
                }
                raw.immediates
                    .extend([Immediate::String(*name), Immediate::Block(*target)]);
            }
            branch_inst = raw;
            &branch_inst
        } else {
            if inst.immediates.len() != 2 {
                return Err(IrError::Semantic(
                    "InlineAsm cannot carry branch labels; use AsmBr".into(),
                ));
            }
            inst
        };
        // 普通汇编只有约束、文本；AsmBr 的内部投影另含命名 Block 出口。
        let lookup = |sid: forge_ir::InternedStr| -> Result<String, IrError> {
            self.ctx
                .type_store
                .as_ref()
                .map(|s| s.lookup_str(sid).to_string())
                .ok_or_else(|| {
                    IrError::Semantic(
                        "InlineAsm：本次编译没有类型表快照，取不到汇编文本".to_string(),
                    )
                })
        };
        let (constraints, text) = match (inst.immediates.first(), inst.immediates.get(1)) {
            (Some(Immediate::String(a)), Some(Immediate::String(b))) => (lookup(*a)?, lookup(*b)?),
            _ => {
                return Err(IrError::Semantic(
                    "InlineAsm 需要两个 String 立即数（约束、汇编文本）".to_string(),
                ));
            }
        };
        // 外部出口保留 Block 类型直到汇编器边界；IR 身份不受机器字宽影响。
        let mut externals: Vec<(String, Block)> = Vec::new();
        let mut k = 2;
        while k + 1 < inst.immediates.len() {
            let (Immediate::String(n), Immediate::Block(v)) =
                (&inst.immediates[k], &inst.immediates[k + 1])
            else {
                break;
            };
            externals.push((lookup(*n)?, *v));
            k += 2;
        }
        let ext_refs: Vec<(&str, Block)> =
            externals.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        if !constraints.is_empty() {
            return self
                .expand_inline_asm_s2a(inst, dfg, &constraints, &text, &ext_refs)
                .map(|()| true);
        }
        if !inst.operands.is_empty() || !inst.results.is_empty() {
            return Err(IrError::Semantic(
                "asm values require register constraints".into(),
            ));
        }

        let parse = self.asm_parse.clone().ok_or_else(|| {
            IrError::Semantic("本 ISA 未提供汇编器：内联汇编无法展开".to_string())
        })?;
        let insts = parse(&text, &ext_refs).ok_or_else(|| {
            IrError::Semantic(format!("内联汇编文本无法被本 ISA 的汇编器解析：{text:?}"))
        })?;
        let location = inst.loc.clone();
        for mi in insts {
            self.inst_ops.push(Default::default());
            self.inst_clobbers.push(Vec::new());
            self.vcode.push_inst_loc(mi, location.clone());
        }
        Ok(true)
    }

    /// 寄存器身份由目录决定；IR值沿其类型进入目标值池，搬运消费对应存储视图。
    fn prepare_asm_value(&mut self, value: Value, dfg: &DataFlowGraph) -> Result<XReg, IrError> {
        let ty = dfg
            .value_type(value)
            .ok_or_else(|| IrError::Semantic("untyped asm value".into()))?;
        let class = self.ctx.reg_class_for(&ty);
        let reg = self.get_or_alloc_xreg(value, class);
        self.ctx.set_value_desc(reg, ty);
        Ok(reg)
    }

    fn expand_inline_asm_s2a(
        &mut self,
        inst: &Instruction,
        dfg: &DataFlowGraph,
        constraints: &str,
        text: &str,
        external: &[(&str, Block)],
    ) -> Result<(), IrError> {
        let resolved = self.asm_register_file().resolve(constraints)?;
        let specs: Vec<_> = resolved
            .iter()
            .map(|s| (s.role, s.register.map(|r| (r.num, r.class))))
            .collect();
        let chosen: Vec<_> = specs.iter().map(|(_, reg)| *reg).collect();
        let need_in = specs
            .iter()
            .filter(|(r, _)| matches!(r, Role::In | Role::InOut))
            .count();
        let need_out = specs
            .iter()
            .filter(|(r, _)| matches!(r, Role::Out | Role::InOut))
            .count();
        if need_in != inst.operands.len()
            || (inst.opcode != Opcode::AsmBr && need_out != inst.results.len())
        {
            return Err(IrError::Semantic(
                "asm constraint/value count mismatch".into(),
            ));
        }
        let asm_text = substitute_placeholders(text, &resolved, self.asm_register_file())?;
        let parse = self.asm_parse.clone().ok_or_else(|| {
            IrError::Semantic("本 ISA 未提供汇编器：内联汇编无法展开".to_string())
        })?;
        let asm_insts = parse(&asm_text, external).ok_or_else(|| {
            IrError::Semantic(format!("内联汇编文本无法被汇编器解析：{asm_text:?}"))
        })?;
        let location = inst.loc.clone();
        let clobbers: Vec<forge_ir::RegClobber> = chosen
            .iter()
            .filter_map(|e| *e)
            .map(|(num, class)| forge_ir::RegClobber::all(num, class))
            .collect();

        // ④ in/inout：搬入（dst 侧写死 = chosen[i]，src 侧绑 vreg）
        let mut next_in = 0usize;
        let mut loaded_inputs = Vec::new();
        for (i, (role, _choice)) in specs.iter().enumerate() {
            if matches!(role, Role::In | Role::InOut) {
                // 此次输入可以直接重装进自己的目标寄存器；此前搬入的值必须保留。
                self.protected_regs
                    .insert(self.inst_ops.len(), loaded_inputs.clone());
                if let Some((num, class)) = chosen[i] {
                    loaded_inputs.push(PReg::new(num, class));
                }
                let vreg = self.prepare_asm_value(inst.operands[next_in], dfg)?;
                next_in += 1;
                let mov = {
                    let (num, cls) = chosen[i].ok_or_else(|| {
                        IrError::Internal("内联 asm 的输入/输出寄存器无法解析".to_string())
                    })?;
                    let physical = self
                        .asm_register_file()
                        .topology
                        .view_as(PReg::new(num, cls), vreg.class())
                        .ok_or_else(|| {
                            forge_ir::inline_asm_gap(
                                "asm carrier has no view for the value register class",
                            )
                        })?;
                    I::make_reg_move(
                        crate::machine::inst::MoveOperand::Physical(physical),
                        crate::machine::inst::MoveOperand::Virtual(vreg.class()),
                        vreg.class().bits(),
                        &self.ctx.target_features,
                    )?
                };
                let (_dst_field, src_fields) = Self::mov_fields(&mov)?;
                self.inst_ops.push(
                    src_fields
                        .into_iter()
                        .map(|field| crate::machine::lowering::OperandBind {
                            vreg,
                            field,
                            role: crate::machine::inst::OperandRole::Use,
                            class: Some(vreg.class()),
                        })
                        .collect(),
                );
                self.inst_clobbers.push(clobbers.clone());
                self.vcode.push_inst_loc(mov, location.clone());
            }
        }
        // ⑤ asm 本体（指令里的寄存器是字面量 ⇒ 不需要绑定；但要带 clobbers）
        for mi in asm_insts {
            self.inst_ops.push(Default::default());
            self.inst_clobbers.push(clobbers.clone());
            self.vcode.push_inst_loc(mi, location.clone());
        }
        if inst.opcode == Opcode::AsmBr {
            // 物理寄存器由每条出口开头的 AsmResult 捕获；此处不能统一搬出。
            return Ok(());
        }
        // ⑥ out/inout：搬出（dst 侧绑 vreg，src 侧写死 = chosen[i]）
        let mut next_out = 0usize;
        for (i, (role, _choice)) in specs.iter().enumerate() {
            if matches!(role, Role::Out | Role::InOut) {
                self.protect_pending_outputs(&specs, next_out);
                let vreg = self.prepare_asm_value(inst.results[next_out], dfg)?;
                next_out += 1;
                let mov = {
                    let (num, cls) = chosen[i].ok_or_else(|| {
                        IrError::Internal("内联 asm 的输入/输出寄存器无法解析".to_string())
                    })?;
                    let physical = self
                        .asm_register_file()
                        .topology
                        .view_as(PReg::new(num, cls), vreg.class())
                        .ok_or_else(|| {
                            forge_ir::inline_asm_gap(
                                "asm carrier has no view for the value register class",
                            )
                        })?;
                    I::make_reg_move(
                        crate::machine::inst::MoveOperand::Virtual(vreg.class()),
                        crate::machine::inst::MoveOperand::Physical(physical),
                        vreg.class().bits(),
                        &self.ctx.target_features,
                    )?
                };
                let (dst_field, _src_field) = Self::mov_fields(&mov)?;
                self.inst_ops
                    .push(smallvec::smallvec![crate::machine::lowering::OperandBind {
                        vreg,
                        field: dst_field,
                        role: crate::machine::inst::OperandRole::Def,
                        class: Some(vreg.class()),
                    }]);
                self.inst_clobbers.push(clobbers.clone());
                self.vcode.push_inst_loc(mov, location.clone());
            }
        }
        Ok(())
    }

    /// 捕获块的唯一前驱决定物理来源；结果只在选中出口的执行路径上定义。
    fn capture_asm_result(
        &mut self,
        inst: &Instruction,
        dfg: &DataFlowGraph,
    ) -> Result<(), IrError> {
        let [Immediate::Uint(index)] = inst.immediates.as_slice() else {
            return Err(IrError::Semantic("invalid asm capture ordinal".into()));
        };
        let mut owners = dfg.blocks().filter_map(|(b, _)| {
            let view = dfg.term_asm_br(b)?;
            view.edges
                .iter()
                .any(|e| e.target == inst.block)
                .then_some(view.constraints)
        });
        let constraints = owners
            .next()
            .ok_or_else(|| IrError::Semantic("asm capture has no owner".into()))?;
        if owners.next().is_some() {
            return Err(IrError::Semantic("asm capture has multiple owners".into()));
        }
        // 选择完全由约束与目标可分配池决定，和降低块的顺序无关；回边也可先降低出口。
        let constraints = self
            .ctx
            .type_store
            .as_ref()
            .unwrap()
            .lookup_str(constraints)
            .to_string();
        let specs: Vec<_> = self
            .asm_register_file()
            .resolve(&constraints)?
            .into_iter()
            .map(|s| (s.role, s.register.map(|r| (r.num, r.class))))
            .collect();
        let outputs: Vec<_> = specs
            .iter()
            .filter(|(r, _)| matches!(r, Role::Out | Role::InOut))
            .collect();
        let &(num, cls) = outputs
            .get(
                usize::try_from(*index)
                    .map_err(|_| IrError::Semantic("asm ordinal overflow".into()))?,
            )
            .and_then(|(_, r)| r.as_ref())
            .ok_or_else(|| IrError::Semantic("missing asm output register".into()))?;
        let [value] = inst.results.as_slice() else {
            return Err(IrError::Semantic("asm capture requires one result".into()));
        };
        let vreg = self.prepare_asm_value(*value, dfg)?;
        let physical = self
            .asm_register_file()
            .topology
            .view_as(PReg::new(num, cls), vreg.class())
            .ok_or_else(|| {
                forge_ir::inline_asm_gap("asm capture carrier has no matching value view")
            })?;
        let mov = I::make_reg_move(
            crate::machine::inst::MoveOperand::Virtual(vreg.class()),
            crate::machine::inst::MoveOperand::Physical(physical),
            vreg.class().bits(),
            &self.ctx.target_features,
        )?;
        let (field, _) = Self::mov_fields(&mov)?;
        self.protect_pending_outputs(&specs, *index as usize);
        self.inst_ops
            .push(smallvec::smallvec![crate::machine::lowering::OperandBind {
                vreg,
                field,
                role: crate::machine::inst::OperandRole::Def,
                class: Some(vreg.class()),
            }]);
        // 保留所有输出寄存器直到最后一次捕获，防止前面的目的值占用后面尚未读取的源。
        self.inst_clobbers.push(
            specs
                .iter()
                .filter_map(|(_, r)| *r)
                .map(|(num, class)| forge_ir::RegClobber::all(num, class))
                .collect(),
        );
        self.vcode.push_inst_loc(mov, inst.loc.clone());
        Ok(())
    }

    /// 本次是纯搬出：目的可复用当前源，但不能覆盖后面尚未捕获的输出。
    fn protect_pending_outputs(
        &mut self,
        specs: &[(Role, Option<(u32, RegClass)>)],
        ordinal: usize,
    ) {
        let pending = specs
            .iter()
            .filter(|(r, _)| matches!(r, Role::Out | Role::InOut))
            .skip(ordinal + 1)
            .filter_map(|(_, p)| p.map(|(num, class)| PReg::new(num, class)))
            .collect();
        self.protected_regs.insert(self.inst_ops.len(), pending);
    }

    /// 取目标声明的搬运指令的目的字段和全部源字段。
    ///
    /// **不能写死 0/1**：汇编器为 `mov rax, rax` 选中的**编码形态**决定字段序号
    /// （`MOV_R_RM` / `MOV_RM_R` 等 form 的 dst/src 位置不同）。按**角色**挑：
    /// 操作数表的顺序契约是"Use 在前、Def 在后"，且模板里写死的字段 `settable == false`
    /// ——源字段可以重复（例如 RISC-V FSGNJ）；搬入时必须全部绑定同一 SSA 值。
    fn mov_fields(inst: &I) -> Result<(u8, Vec<u8>), IrError> {
        use crate::machine::inst::OperandRole;
        let ops = inst.operands();
        let dst = ops
            .iter()
            .find(|o| o.role == OperandRole::Def && o.settable)
            .map(|o| o.field)
            .ok_or_else(|| {
                IrError::Internal("搬运指令没有可改写的 dst 字段（mov 形态不对？）".to_string())
            })?;
        if ops
            .iter()
            .any(|o| o.field == dst && o.role == OperandRole::Use)
        {
            return Err(IrError::Semantic(
                "目标寄存器搬移必须纯写目的字段，不能读取旧值".into(),
            ));
        }
        let src: Vec<_> = ops
            .iter()
            .filter(|o| o.role == OperandRole::Use && o.settable && o.field != dst)
            .map(|o| o.field)
            .collect();
        if src.is_empty() {
            return Err(IrError::Internal("搬运指令没有可改写的源字段".into()));
        }
        Ok((dst, src))
    }
}

/// 修饰符交由目标目录解释，转义大括号保留为字面文本。
fn substitute_placeholders(
    text: &str,
    operands: &[AsmOperand],
    registers: &crate::machine::inline_asm::AsmRegisterFile,
) -> Result<String, IrError> {
    let mut out = String::with_capacity(text.len());
    let mut next = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' && chars.peek() == Some(&'{') {
            chars.next();
            out.push('{');
            continue;
        }
        if c == '}' && chars.peek() == Some(&'}') {
            chars.next();
            out.push('}');
            continue;
        }
        if c != '{' {
            out.push(c);
            continue;
        }
        let mut spec = String::new();
        loop {
            match chars.next() {
                Some('}') => break,
                Some(ch) => spec.push(ch),
                None => return Err(IrError::Semantic("unclosed asm brace".into())),
            }
        }
        let (index, modifier) = spec
            .split_once(':')
            .map_or((spec.as_str(), None), |(i, m)| (i, Some(m)));
        let idx = if index.is_empty() {
            let i = next;
            next += 1;
            i
        } else {
            index
                .parse::<usize>()
                .map_err(|_| IrError::Semantic(format!("invalid asm operand {{{spec}}}")))?
        };
        let modifier = modifier
            .map(|m| {
                let mut chars = m.chars();
                let key = chars
                    .next()
                    .ok_or_else(|| IrError::Semantic("empty asm modifier".into()))?;
                if chars.next().is_some() {
                    return Err(IrError::Semantic(
                        "asm modifier must be one character".into(),
                    ));
                }
                Ok(key)
            })
            .transpose()?;
        let operand = operands
            .get(idx)
            .ok_or_else(|| IrError::Semantic(format!("asm operand {idx} is out of bounds")))?;
        out.push_str(registers.spelling(operand, modifier)?);
    }
    Ok(out)
}
