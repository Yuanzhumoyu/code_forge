//! 块参数采用独立虚拟寄存器，所有入边执行显式并行拷贝。
//!
//! 把 Branch/Switch/AsmBr 的传参边拆成无参数跳板，搬移只在选中的边执行。
//! 不能把参数别名到某个前驱的实参：其它前驱传入不同值、同一值重复传参以及
//! 循环交换参数都会破坏这种映射。缺少目标搬移指令时明确失败，不回退到别名。
//! 搬移类来自目标类型映射，既不假定 64 位 GPR，也不将浮点/向量混进整数池。

use crate::pipeline::compiler::CompileState;
use forge_ir::{Block, Function, IrError, TermKind, Value, XReg};

/// 拆的是每条携带参数的边，不只是 critical edge。两条边可以指向同一块，
/// 但携带不同实参；因此不能用按目标块批量 retarget 的接口。
pub(crate) fn split_param_edges(func: &Function, owned: &mut Option<Function>) -> bool {
    let f = owned.as_ref().unwrap_or(func);
    let blocks: Vec<_> = f
        .dfg
        .blocks()
        .filter_map(|(block, _)| {
            let needs = match f.dfg.term_kind(block) {
                Some(TermKind::Branch) => f
                    .dfg
                    .term_branch(block)
                    .is_some_and(|(_, _, t, _, e)| !t.is_empty() || !e.is_empty()),
                Some(TermKind::Switch) => f.dfg.term_switch(block).is_some_and(|v| {
                    !v.default_args.is_empty() || v.cases.iter().any(|c| !c.args.is_empty())
                }),
                Some(TermKind::AsmBr) => f
                    .dfg
                    .term_asm_br(block)
                    .is_some_and(|v| v.edges.iter().any(|e| !e.args.is_empty())),
                _ => false,
            };
            needs.then_some(block)
        })
        .collect();
    if blocks.is_empty() {
        return false;
    }
    let f = owned.get_or_insert_with(|| func.clone());
    for block in blocks {
        if let Some(view) = f.dfg.term_asm_br(block) {
            let (constraints, text, inputs, fallthrough) = (
                view.constraints,
                view.text,
                view.inputs.to_vec(),
                view.fallthrough,
            );
            let edges: Vec<_> = view
                .edges
                .iter()
                .map(|e| (e.name, e.target, e.args.to_vec()))
                .collect();
            let edges: Vec<_> = edges
                .into_iter()
                .map(|(n, t, a)| (n, trampoline(f, block, t, &a), &[][..]))
                .collect();
            f.asm_br(block, constraints, text, &inputs, fallthrough, &edges);
            continue;
        }
        if let Some((cond, t, ta, e, ea)) = f.dfg.term_branch(block) {
            let (ta, ea) = (ta.to_vec(), ea.to_vec());
            let t = trampoline(f, block, t, &ta);
            let e = trampoline(f, block, e, &ea);
            f.branch(block, cond, t, [], e, []);
        } else if let Some(v) = f.dfg.term_switch(block) {
            let discr = v.discriminant;
            let default = v.default_block;
            let args = v.default_args.to_vec();
            let cases: Vec<_> = v
                .cases
                .iter()
                .map(|c| (c.value, c.target, c.args.to_vec()))
                .collect();
            let default = trampoline(f, block, default, &args);
            let cases: Vec<_> = cases
                .into_iter()
                .map(|(key, target, args)| (key, trampoline(f, block, target, &args), &[][..]))
                .collect();
            f.switch(block, discr, default, [], &cases);
        }
    }
    true
}

fn trampoline(f: &mut Function, source: Block, target: Block, args: &[Value]) -> Block {
    if args.is_empty() {
        return target;
    }
    let edge = f.dfg.make_block();
    // 普通分支的传参跳板紧邻源块：短条件跳转只跨边搬移，再用无条件
    // 跳转到真实后继。把所有跳板堆到函数末尾会人为制造跨整个函数的
    // 条件跳转，循环合法化产生的大函数因此可能超出目标的短分支范围。
    // AsmBr 可含隐式顺序落下，保持它原来的块顺序，不能插入边搬移截获落下路径。
    if matches!(f.dfg.term_kind(source), Some(TermKind::AsmBr)) {
        f.layout.push(edge);
    } else {
        let position = f
            .layout
            .block_order
            .iter()
            .position(|&b| b == source)
            .unwrap();
        f.layout.block_order.insert(position + 1, edge);
    }
    f.jump(edge, target, args);
    // 边搬移仍归属于原终结符，让调试位置和后续合法化的诊断有来源。
    let location = f
        .dfg
        .inst_data(f.dfg.block_terminator(source).unwrap())
        .loc
        .clone();
    let term = f.dfg.block_terminator(edge).unwrap();
    f.dfg.inst_mut(term).loc = location;
    edge
}

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    pub(crate) fn pre_allocate_block_param_xregs(&mut self, func: &Function) {
        for (block, data) in func.dfg.blocks() {
            if Some(block) == func.entry_block {
                continue;
            }
            let pairs: Vec<_> = data
                .param_values
                .iter()
                .zip(&data.params)
                .map(|(&value, &ty)| {
                    let class = self.value_reg_class(ty);
                    let xreg = self.ctx.alloc_xreg(class);
                    self.ctx.set_value_desc(xreg, ty);
                    self.value_to_xreg.insert(value, xreg);
                    (xreg, class)
                })
                .collect();
            self.block_param_xregs.insert(block, pairs);
        }
    }

    /// 先保存全部源，再写全部目的；交换、重复实参和溢出均保持并行拷贝语义。
    pub(crate) fn emit_block_arg_copies(
        &mut self,
        dfg: &forge_ir::DataFlowGraph,
        block: Block,
    ) -> Result<(), IrError> {
        let Some((succ, args)) = dfg.term_jump(block) else {
            return Ok(());
        };
        let params = self
            .block_param_xregs
            .get(succ)
            .cloned()
            .unwrap_or_default();
        if args.len() != params.len() {
            return Err(IrError::Internal(
                "block argument count differs from destination parameters".into(),
            ));
        }
        struct PendingMove {
            dst: XReg,
            src: XReg,
            class: crate::prelude::RegClass,
            ty: Option<forge_ir::TypeId>,
        }
        let mut pending: Vec<PendingMove> = Vec::new();
        for (&arg, (dst, class)) in args.iter().zip(params) {
            // 源定义的块可能在线性布局中靠后；预分配仍须建立同一个值身份。
            let src = self.get_or_alloc_xreg(arg, class);
            if src == dst {
                continue;
            }
            pending.push(PendingMove {
                dst,
                src,
                class,
                ty: dfg.value_type(arg),
            });
        }
        // 并行拷贝调度：目的不在任何剩余源中被读时可直接写；只有真正成环时
        // 才分配一个临时保存源值。旧实现给每个实参都造 tmp 与两条搬移，
        // 循环回边会凭空多出与参数同量的临时 vreg，显著抬高寄存器压力。
        while !pending.is_empty() {
            let ready = pending.iter().enumerate().find_map(|(i, m)| {
                let src_used = pending
                    .iter()
                    .enumerate()
                    .any(|(j, other)| j != i && other.src == m.dst);
                (!src_used).then_some(i)
            });
            if let Some(i) = ready {
                let m = pending.remove(i);
                self.push_move(m.dst, m.src, m.class)?;
                continue;
            }
            // 环：保存首个搬移的源到新临时，再把所有读该源的待办改读临时。
            let src = pending[0].src;
            let class = pending[0].class;
            let ty = pending[0].ty;
            let tmp = self.ctx.alloc_xreg(class);
            if let Some(ty) = ty {
                self.ctx.set_value_desc(tmp, ty);
            }
            self.push_move(tmp, src, class)?;
            for m in pending.iter_mut() {
                if m.src == src {
                    m.src = tmp;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn push_move(
        &mut self,
        dst: XReg,
        src: XReg,
        class: crate::prelude::RegClass,
    ) -> Result<(), IrError> {
        self.push_move_bits(dst, src, class.bits())
    }

    /// 值位宽独立于源／目的分配池；跨文件搬运保留两方自己的寄存器类。
    pub(crate) fn push_move_bits(
        &mut self,
        dst: XReg,
        src: XReg,
        bits: u16,
    ) -> Result<(), IrError> {
        // 指令字段使用合法的占位索引；真实值身份写在 OperandBind 中，由分配器回填。
        let inst = I::make_reg_move(
            crate::machine::inst::MoveOperand::Virtual(dst.class()),
            crate::machine::inst::MoveOperand::Virtual(src.class()),
            bits,
            &self.ctx.target_features,
        )?;
        // 字段顺序由目标操作数表给出。RISC-V 浮点复制有两个相同源输入，
        // 必须全部绑定，否则分配回写后第三字段仍停在占位寄存器。
        let operands = inst.operands();
        let binds = operands
            .iter()
            // 纯搬移表中的 InOut 目的覆盖旧值；旁表只绑定其 Def，避免把旧目的
            // 当成额外源。字段的复用约束仍由机器操作数描述交给分配器处理。
            .filter(|operand| {
                operand.role == crate::machine::inst::OperandRole::Def
                    || !operands.iter().any(|d| {
                        d.field == operand.field && d.role == crate::machine::inst::OperandRole::Def
                    })
            })
            .map(|operand| crate::machine::lowering::OperandBind {
                vreg: if operand.role == crate::machine::inst::OperandRole::Def {
                    dst
                } else {
                    src
                },
                field: operand.field,
                role: operand.role,
                class: operand.class.or(Some(
                    if operand.role == crate::machine::inst::OperandRole::Def {
                        dst.class()
                    } else {
                        src.class()
                    },
                )),
            })
            .collect();
        self.vcode.push_inst(inst);
        self.inst_ops.push(binds);
        self.inst_clobbers.push(Vec::new());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};

    #[test]
    fn branch_argument_edges_stay_next_to_their_source() {
        let ty = TypeId::I64;
        let mut b = FunctionBuilder::new(
            "local_edges",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::BOOL, "cond"), (ty, "a"), (ty, "b")], &[ty]),
        );
        let (entry, p) = b.create_entry_block();
        let (done, q) = b.create_block_with_tys(&[ty]);
        b.switch_to_block(entry);
        b.branch(p[0], done, &[p[1]], done, &[p[2]]);
        b.switch_to_block(done);
        b.ret(&[q[0]]);
        let f = b.finish().unwrap();
        let mut owned = None;
        assert!(split_param_edges(&f, &mut owned));
        let f = owned.unwrap();
        forge_ir::Verifier::with_ctx(f.types.clone())
            .verify(&f)
            .unwrap();
        let (_, yes, _, no, _) = f.dfg.term_branch(entry).unwrap();
        // 两条边即使目标相同也必须保留不同实参；只移动跳板，不改变 SSA 边契约。
        assert_eq!(f.dfg.term_jump(yes), Some((done, &[p[1]][..])));
        assert_eq!(f.dfg.term_jump(no), Some((done, &[p[2]][..])));
        assert_eq!(&f.layout.block_order[..3], &[entry, no, yes]);
    }

    /// Switch 机器指令降级仍有独立缺口；这里直接校验规范化后的实际 IR 边语义，
    /// 不能将它算成发行 ISA 已支持 Switch 执行。
    #[test]
    fn switch_default_and_cases_keep_distinct_arguments() {
        let ty = TypeId::I32;
        let mut b = FunctionBuilder::new(
            "switch_edges",
            TypeContext::new(),
            FunctionSignature::new(&[(ty, "key"), (ty, "a"), (ty, "b")], &[ty]),
        );
        let (entry, p) = b.create_entry_block();
        let (done, q) = b.create_block_with_tys(&[ty, ty]);
        b.switch_to_block(entry);
        b.switch(
            p[0],
            done,
            &[(0, done, &[p[1], p[2]]), (1, done, &[p[2], p[1]])],
        );
        b.switch_to_block(done);
        let result = b.isub(q[0], q[1]);
        b.ret(&[result]);
        let mut f = b.finish().unwrap();
        f.switch(
            entry,
            p[0],
            done,
            [p[1], p[1]],
            &[(0, done, &[p[1], p[2]]), (1, done, &[p[2], p[1]])],
        );
        let mut owned = None;
        assert!(split_param_edges(&f, &mut owned));
        let rewritten = owned.as_ref().unwrap();
        forge_ir::Verifier::with_ctx(rewritten.types.clone())
            .verify(rewritten)
            .unwrap();
        rewritten.use_lists.verify(&rewritten.dfg).unwrap();
        let view = rewritten.dfg.term_switch(entry).unwrap();
        for (edge, expected) in [
            (view.default_block, [p[1], p[1]]),
            (view.cases[0].target, [p[1], p[2]]),
            (view.cases[1].target, [p[2], p[1]]),
        ] {
            let (target, args) = rewritten.dfg.term_jump(edge).unwrap();
            assert_eq!(target, done);
            assert_eq!(args, expected);
        }
        assert_eq!(f.dfg.term_switch(entry).unwrap().default_args, [p[1], p[1]]);
        assert!(
            !split_param_edges(&f, &mut owned),
            "normalization is idempotent"
        );
    }
}
