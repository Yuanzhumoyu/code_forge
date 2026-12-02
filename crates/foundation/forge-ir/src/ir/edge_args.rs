//! 逐条真实控制流边改写实参。相同目标不合并，调用输入与边实参各自保留。
use super::function::Function;
use crate::{Block, TermKind, Value};

impl crate::DataFlowGraph {
    /// 返回到目标块的所有真实边实参，保留重复目标与空实参边。
    pub fn edge_args_to(&self, block: Block, target: Block) -> Vec<&[Value]> {
        let edges = match self.term_kind(block) {
            Some(TermKind::Jump) => self.term_jump(block).into_iter().collect(),
            Some(TermKind::Branch) => {
                let (_, yes, ya, no, na) = self.term_branch(block).unwrap();
                vec![(yes, ya), (no, na)]
            }
            Some(TermKind::Switch) => {
                let view = self.term_switch(block).unwrap();
                std::iter::once((view.default_block, view.default_args))
                    .chain(view.cases.iter().map(|case| (case.target, case.args)))
                    .collect()
            }
            Some(TermKind::Invoke) => {
                let (_, _, _, normal, na, unwind, ua) = self.term_invoke(block).unwrap();
                vec![(normal, na), (unwind, ua)]
            }
            Some(TermKind::AsmBr) => self
                .term_asm_br(block)
                .unwrap()
                .edges
                .into_iter()
                .map(|edge| (edge.target, edge.args))
                .collect(),
            _ => Vec::new(),
        };
        edges
            .into_iter()
            .filter(|(block, _)| *block == target)
            .map(|(_, args)| args)
            .collect()
    }

    /// 仅当所有真实边在该位置传同一值时返回；缺边、缺实参或不同值均无结论。
    pub fn common_edge_arg(&self, block: Block, target: Block, index: usize) -> Option<Value> {
        let edges = self.edge_args_to(block, target);
        let value = *edges.first()?.get(index)?;
        edges
            .iter()
            .all(|args| args.get(index) == Some(&value))
            .then_some(value)
    }
}

impl Function {
    /// 不会失败的逐边变换，与带错误的变换共用同一个终结符写入入口。
    pub fn map_edge_args(
        &mut self,
        block: Block,
        mut map: impl FnMut(Block, &[Value]) -> Vec<Value>,
    ) {
        let result = self.try_map_edge_args(
            block,
            |_, target, args| -> Result<_, std::convert::Infallible> { Ok(map(target, args)) },
        );
        match result {
            Ok(()) => {}
            Err(error) => match error {},
        }
    }

    /// 对每条边的原始实参调用一次转换器，再重建完整终结符。
    ///
    /// 转换器可在前驱中生成传值指令；所有边都读取原载荷，适用于两阶段块参数
    /// 拆分与循环并行复制。返回值、invoke 调用输入和汇编输入不属于边实参。
    /// 出错时调用者应丢弃本次变换；已经生成的普通指令不会回滚。
    pub fn try_map_edge_args<E>(
        &mut self,
        block: Block,
        mut map: impl FnMut(&mut Self, Block, &[Value]) -> Result<Vec<Value>, E>,
    ) -> Result<(), E> {
        let Some(at) = self.dfg.block_terminator(block) else {
            return Ok(());
        };
        let original = self.dfg.inst_data(at).clone();
        match self.dfg.term_kind(block) {
            Some(TermKind::Jump) => {
                let (target, args) = self.dfg.term_jump(block).unwrap();
                let (target, args) = (target, args.to_vec());
                let args = map(self, target, &args)?;
                self.jump(block, target, args);
            }
            Some(TermKind::Branch) => {
                let (cond, yes, ya, no, na) = self.dfg.term_branch(block).unwrap();
                let (cond, yes, ya, no, na) = (cond, yes, ya.to_vec(), no, na.to_vec());
                let ya = map(self, yes, &ya)?;
                let na = map(self, no, &na)?;
                self.branch(block, cond, yes, ya, no, na);
            }
            Some(TermKind::Switch) => {
                let view = self.dfg.term_switch(block).unwrap();
                let (value, target, args) = (
                    view.discriminant,
                    view.default_block,
                    view.default_args.to_vec(),
                );
                let cases: Vec<_> = view
                    .cases
                    .iter()
                    .map(|c| (c.value, c.target, c.args.to_vec()))
                    .collect();
                let args = map(self, target, &args)?;
                let mut converted = Vec::with_capacity(cases.len());
                for (value, target, args) in cases {
                    converted.push((value, target, map(self, target, &args)?));
                }
                let refs: Vec<_> = converted
                    .iter()
                    .map(|(v, t, a)| (*v, *t, a.as_slice()))
                    .collect();
                self.switch(block, value, target, args, &refs);
            }
            Some(TermKind::Invoke) => {
                let (callee, args, ty, normal, na, unwind, ua) =
                    self.dfg.term_invoke(block).unwrap();
                let (callee, args, ty, normal, na, unwind, ua) = (
                    callee,
                    args.to_vec(),
                    ty,
                    normal,
                    na.to_vec(),
                    unwind,
                    ua.to_vec(),
                );
                let na = map(self, normal, &na)?;
                let ua = map(self, unwind, &ua)?;
                self.invoke(block, callee, args, ty, normal, na, unwind, ua);
            }
            Some(TermKind::AsmBr) => {
                let view = self.dfg.term_asm_br(block).unwrap();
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
                let mut converted = Vec::with_capacity(edges.len());
                for (name, target, args) in edges {
                    converted.push((name, target, map(self, target, &args)?));
                }
                let refs: Vec<_> = converted
                    .iter()
                    .map(|(n, t, a)| (*n, *t, a.as_slice()))
                    .collect();
                self.asm_br(block, constraints, text, &inputs, fallthrough, &refs);
            }
            _ => return Ok(()),
        }
        // 只改边实参，终结符的源码位置、可观察性与语义附件仍属于同一操作。
        let now = self.dfg.block_terminator(block).unwrap();
        let data = self.dfg.inst_mut(now);
        data.loc = original.loc.clone();
        data.flags = original.flags;
        for metadata in original.metadata() {
            data.attach_metadata(metadata.clone());
        }
        Ok(())
    }
}
