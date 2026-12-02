//! 汇编出口是 CFG 边，不是目标相关的整数标签号。
//! AsmBr 自身无 SSA 输出；有输出时每条边先进入专用捕获块，再进入普通控制流。
use crate::{Block, DataFlowGraph, Function, Immediate, InstFlags, InternedStr, Opcode, Value};

pub struct AsmEdge<'a> {
    pub name: InternedStr,
    pub target: Block,
    pub args: &'a [Value],
}

pub struct AsmBranch<'a> {
    pub constraints: InternedStr,
    pub text: InternedStr,
    pub inputs: &'a [Value],
    /// 第一个出口是 fallthrough；其名字为空，不交给汇编器。
    pub fallthrough: bool,
    pub edges: Vec<AsmEdge<'a>>,
}

impl DataFlowGraph {
    /// 严格解码完整载荷：坏计数或旧 Uint 块号一律失败。
    pub fn term_asm_br(&self, block: Block) -> Option<AsmBranch<'_>> {
        let inst = self.inst_data(self.block_terminator(block)?);
        if inst.opcode != Opcode::AsmBr || !inst.results.is_empty() {
            return None;
        }
        let [
            Immediate::String(constraints),
            Immediate::String(text),
            Immediate::Uint(input_count),
            Immediate::Uint(fallthrough),
            tail @ ..,
        ] = inst.immediates.as_slice()
        else {
            return None;
        };
        if *fallthrough > 1
            || !tail.len().is_multiple_of(3)
            || (*fallthrough == 1 && tail.is_empty())
        {
            return None;
        }
        let mut cursor = usize::try_from(*input_count).ok()?;
        let inputs = inst.operands.get(..cursor)?;
        let mut edges = Vec::new();
        for triple in tail.as_chunks::<3>().0 {
            let [
                Immediate::String(name),
                Immediate::Block(target),
                Immediate::Uint(count),
            ] = triple
            else {
                return None;
            };
            let end = cursor.checked_add(usize::try_from(*count).ok()?)?;
            edges.push(AsmEdge {
                name: *name,
                target: *target,
                args: inst.operands.get(cursor..end)?,
            });
            cursor = end;
        }
        if cursor != inst.operands.len() {
            return None;
        }
        Some(AsmBranch {
            constraints: *constraints,
            text: *text,
            inputs,
            fallthrough: *fallthrough == 1,
            edges,
        })
    }
}

impl Function {
    /// 校验并返回每条出口上的捕获指令。输出是出口定义，不能在汇编前引用。
    /// 有输出的出口必须独占入边且无参数，保证寄存器捕获早于任何参数搬移。
    pub fn asm_output_captures(
        &self,
        block: Block,
    ) -> Result<Vec<Vec<crate::Inst>>, crate::IrError> {
        let fail = |message: &str| crate::IrError::Semantic(format!("AsmBr outputs: {message}"));
        let view = self
            .dfg
            .term_asm_br(block)
            .ok_or_else(|| fail("invalid terminator"))?;
        let store = self.types.borrow();
        let mut count = 0;
        for item in store
            .lookup_str(view.constraints)
            .split(';')
            .filter(|s| !s.is_empty())
        {
            let fields: Vec<_> = item.split(',').collect();
            if fields.len() != 2 || fields[1].is_empty() {
                return Err(fail("invalid register constraint"));
            }
            match fields[0] {
                "o" | "io" => count += 1,
                "i" | "c" => {}
                _ => return Err(fail("unknown constraint role")),
            }
        }
        let mut expected_types = None;
        let mut captures = Vec::new();
        for edge in &view.edges {
            let target = self
                .dfg
                .block_opt(edge.target)
                .ok_or_else(|| fail("missing exit block"))?;
            if count > 0 {
                let incoming = self
                    .dfg
                    .blocks()
                    .map(|(b, _)| {
                        if let Some(v) = self.dfg.term_asm_br(b) {
                            v.edges.iter().filter(|e| e.target == edge.target).count()
                        } else {
                            usize::from(self.dfg.block_successors(b).contains(&edge.target))
                        }
                    })
                    .sum::<usize>();
                if incoming != 1
                    || self.entry_block == Some(edge.target)
                    || !target.params.is_empty()
                    || !edge.args.is_empty()
                {
                    return Err(fail(
                        "each output exit must have one incoming edge and no block parameters",
                    ));
                }
            }
            let live: Vec<_> = target
                .inst_order
                .iter()
                .copied()
                .filter(|&i| !self.dfg.inst_data(i).is_tombstone())
                .collect();
            let mut selected = Vec::new();
            let mut types = Vec::new();
            for (position, &id) in live.iter().enumerate() {
                let inst = self.dfg.inst_data(id);
                if position < count {
                    if inst.opcode != Opcode::AsmResult
                        || !inst.operands.is_empty()
                        || inst.results.len() != 1
                        || inst.immediates.as_slice() != [Immediate::Uint(position as u64)]
                    {
                        return Err(fail(
                            "exit must begin with all output captures in ordinal order",
                        ));
                    }
                    let ty = self
                        .dfg
                        .value_type(inst.results[0])
                        .ok_or_else(|| fail("untyped capture"))?;
                    types.push(ty);
                    selected.push(id);
                } else if inst.opcode == Opcode::AsmResult {
                    return Err(fail("capture outside the output prefix"));
                }
            }
            if selected.len() != count {
                return Err(fail("missing output captures"));
            }
            if expected_types
                .as_ref()
                .is_some_and(|expected| *expected != types)
            {
                return Err(fail("output types differ between exits"));
            }
            expected_types = Some(types);
            captures.push(selected);
        }
        if count > 0 && view.edges.is_empty() {
            return Err(fail("output constraints require an exit"));
        }
        Ok(captures)
    }

    /// 第一条边可选为正常出口，其余边的 name 对应文本中的外部标签。
    /// 值参数遵循普通 SSA 边契约；修改通过终结符入口更新 use-list 与 CFG 修订。
    #[allow(clippy::too_many_arguments)] // 输入、出口和文本是完整终结符载荷，不能省略任何语义。
    pub fn asm_br(
        &mut self,
        block: Block,
        constraints: InternedStr,
        text: InternedStr,
        inputs: &[Value],
        fallthrough: bool,
        edges: &[(InternedStr, Block, &[Value])],
    ) {
        let mut operands = smallvec::SmallVec::from_slice(inputs);
        let mut immediates = smallvec::smallvec![
            Immediate::String(constraints),
            Immediate::String(text),
            Immediate::Uint(inputs.len() as u64),
            Immediate::Uint(u64::from(fallthrough))
        ];
        for &(name, target, args) in edges {
            immediates.extend([
                Immediate::String(name),
                Immediate::Block(target),
                Immediate::Uint(args.len() as u64),
            ]);
            operands.extend_from_slice(args);
        }
        self.set_terminator(block, Opcode::AsmBr, operands, immediates);
        let term = self.dfg.block_terminator(block).unwrap();
        self.dfg.inst_mut(term).flags = InstFlags::SIDE_EFFECT;
    }
}
