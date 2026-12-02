//! 肢发射器：即时登记指令及使用关系，按锚点批量提交块内顺序。
//!
//! 指令句柄稳定，顺序编辑不应对每条新增指令扫描整个块。新增指令先按发射顺序
//! 挂到锚点上，每轮结束时统一展开；下一轮和后续管线看到的仍是 `inst_order`。
//! 就地改写操作数必须刷新使用关系；提前返回时也提交已生成指令的顺序。

use super::*;
use forge_ir::entity::map::SecondaryMap;

/// 肢/指令发射器。
pub(super) struct LimbEmitter<'a> {
    pub(super) func: &'a mut Function,
    /// 新增指令数（`ChangeSet::new_insts`）。
    pub(super) created: usize,
    /// 新增常量数（`ChangeSet::new_consts`）。
    pub(super) consts: usize,
    /// 锚点之前的新增指令，允许新增指令本身成为后续发射的锚点。
    pending: SecondaryMap<Inst, Vec<Inst>>,
    /// 受影响的块及其新增条目数，用于一次性预留最终顺序的容量。
    pending_blocks: SecondaryMap<Block, usize>,
}

impl<'a> LimbEmitter<'a> {
    pub(super) fn new(func: &'a mut Function) -> Self {
        Self {
            func,
            created: 0,
            consts: 0,
            pending: SecondaryMap::new(),
            pending_blocks: SecondaryMap::new(),
        }
    }

    /// 肢类型（`i<W>`）。
    pub(super) fn limb_ty(&self, w: u32) -> TypeId {
        self.func.types.int_ty(w)
    }

    /// 在 `anchor` **之前**插入一条单结果指令，返回结果值。
    pub(super) fn emit_before(
        &mut self,
        anchor: Inst,
        op: Opcode,
        ops: &[Value],
        imms: &[Immediate],
        ty: TypeId,
    ) -> Value {
        let block = self.func.dfg.inst_data(anchor).block;
        let inst = self.func.make_inst(
            op,
            block,
            smallvec::SmallVec::from_slice(ops),
            smallvec::SmallVec::from_slice(imms),
            &[ty],
            InstFlags::NONE,
        );
        let v = self.func.dfg.inst_data(inst).results[0];
        self.created += 1;
        self.place_before(anchor, inst);
        v
    }

    /// 将刚追加的指令挂到锚点前，使用关系仍即时可见。
    fn place_before(&mut self, anchor: Inst, inst: Inst) {
        // 展开后的算术、地址计算和私有槽访问仍属于原源码位置。
        // 值范围、别名及访存约束不能一并复制；实际子访问由 mem 单独继承。
        self.func.dfg.inst_mut(inst).loc = self.func.dfg.inst_data(anchor).loc.clone();
        let block = self.func.dfg.inst_data(anchor).block;
        let last = {
            let order = &mut self.func.dfg.block_mut(block).inst_order;
            order.pop().expect("刚插入的指令必在块尾")
        };
        debug_assert_eq!(last, inst, "块尾必须就是刚插入的那条");
        self.pending.get_mut_or_default(anchor).push(last);
        *self.pending_blocks.get_mut_or_default(block) += 1;
    }

    /// 每个受影响的块只重建一次顺序，代价与原条目数和新增条目数之和成正比。
    pub(super) fn commit(&mut self) {
        for (block, &added) in self.pending_blocks.iter() {
            let mut stack = std::mem::take(&mut self.func.dfg.block_mut(block).inst_order);
            let mut order = Vec::with_capacity(stack.len() + added);
            stack.reverse();
            while let Some(inst) = stack.pop() {
                if let Some(before) = self.pending.remove(inst) {
                    // 显式栈支持嵌套锚点；不随展开深度消耗调用栈。
                    stack.push(inst);
                    stack.extend(before.into_iter().rev());
                } else {
                    order.push(inst);
                }
            }
            self.func.dfg.block_mut(block).inst_order = order;
        }
        self.pending_blocks.clear();
        assert!(self.pending.is_empty(), "发射锚点必须在所属块的顺序中");
    }

    /// 在 `anchor` 之前插入一条 `store`（无结果）。
    pub(super) fn emit_before_store(&mut self, anchor: Inst, v: Value, addr: Value) -> Inst {
        let block = self.func.dfg.inst_data(anchor).block;
        let inst = self.func.make_inst(
            Opcode::Store,
            block,
            smallvec::smallvec![v, addr],
            smallvec::smallvec![],
            &[],
            InstFlags::NONE,
        );
        self.created += 1;
        self.place_before(anchor, inst);
        inst
    }

    /// 就地改写一条指令（保留结果值身份），并刷新使用边。
    pub(super) fn rewrite_in_place(&mut self, inst: Inst, op: Opcode, ops: &[Value]) {
        {
            let d = self.func.dfg.inst_mut(inst);
            d.opcode = op;
            d.operands = smallvec::SmallVec::from_slice(ops);
            d.immediates = smallvec::SmallVec::new();
        }
        self.func.refresh_inst_uses(inst);
    }

    /// 把指令变成 `Nop` 墓碑（调用方保证此时已无使用者）。
    /// 保留结果身份和顺序条目，使尚未提交的新增指令仍能定位原锚点。
    pub(super) fn kill(&mut self, inst: Inst) {
        self.func.tombstone_inst(inst);
    }

    /// `i<w>` 常量（走整数常量池，值的规范化由 `canonical_int` 负责）。
    pub(super) fn iconst_in(&mut self, anchor: Inst, value: u64, w: u32) -> Value {
        let bits = self.limb_bits(w);
        let cid = self
            .func
            .constants
            .intern_int(canonical_int(u128::from(value), bits) as i128, bits);
        self.consts += 1;
        let ty = self.limb_ty(w);
        self.emit_before(anchor, Opcode::Iconst, &[], &[Immediate::Const(cid)], ty)
    }

    /// `PTR` 类型的偏移常量。
    ///
    /// **必须**是 PTR 类型：用 `i64` 常量去和 `ptr` 相加会生成 `add ptr, i64`（类型混用），
    /// 实测会让地址算错（症状是"高半读到 0"）。
    pub(super) fn iconst_ptr_in(&mut self, anchor: Inst, value: u64) -> Value {
        // 指针宽度与整数肢宽独立，例如 32 位地址配 64 位整数运算。
        let bits = self
            .func
            .types
            .borrow()
            .scalar_bits(TypeId::PTR)
            .expect("pointer width");
        let cid = self.func.constants.intern_int(value as i128, bits);
        self.consts += 1;
        self.emit_before(
            anchor,
            Opcode::Iconst,
            &[],
            &[Immediate::Const(cid)],
            TypeId::PTR,
        )
    }

    /// 两值相加（PTR 语义）：`a + b`，结果类型 `PTR`。
    pub(super) fn ptr_add(&mut self, anchor: Inst, a: Value, b: Value) -> Value {
        self.emit_before(anchor, Opcode::Iadd, &[a, b], &[], TypeId::PTR)
    }

    /// 把 `i1` 值零扩展成 `i<W>`，供比较标志在目标计算肢中组合。
    pub(super) fn zext_bool(&mut self, anchor: Inst, v: Value, w: u32) -> Value {
        let ty = self.limb_ty(w);
        self.emit_before(anchor, Opcode::Uextend, &[v], &[], ty)
    }

    /// 三目（窄值）。
    pub(super) fn select(
        &mut self,
        anchor: Inst,
        c: Value,
        a: Value,
        b: Value,
        ty: TypeId,
    ) -> Value {
        self.emit_before(anchor, Opcode::Select, &[c, a, b], &[], ty)
    }

    fn limb_bits(&self, w: u32) -> u32 {
        let _ = self;
        w
    }
}

impl Drop for LimbEmitter<'_> {
    fn drop(&mut self) {
        // 改写失败不回滚 DFG；已登记的指令必须同时保留在块顺序中。
        self.commit();
    }
}

/// `W` 位的全 1 掩码（`W ≤ 64`）。
pub(super) fn mask_of(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(f: &Function, value: Value) -> Inst {
        let ValueDef::Inst(inst, _) = f.dfg.value_data(value).def else {
            panic!("发射结果必须有指令定义");
        };
        inst
    }

    /// 非顺序锚点、多块、嵌套锚点及墓碑都保留逐次插入的顺序语义。
    #[test]
    fn batch_order_preserves_anchors_dependencies_and_locations() {
        let types = TypeContext::new();
        let ty = types.int_ty(32);
        let mut b = FunctionBuilder::new(
            "batch_order",
            types,
            FunctionSignature::new(&[(TypeId::PTR, "out")], &[]),
        );
        let (entry, p) = b.create_entry_block();
        let a = b.const_int(1, ty);
        let c = b.const_int(2, ty);
        let next = b.create_block();
        b.jump(next, &[]);
        b.switch_to_block(next);
        let d = b.const_int(3, ty);
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        let (a, c, d) = (definition(&f, a), definition(&f, c), definition(&f, d));
        let location = forge_ir::analysis::debug_info::SourceLocation::new("batch.rs", 9, 4);
        for inst in [a, c, d] {
            f.dfg.inst_mut(inst).loc = Some(location.clone());
        }
        let mut e = LimbEmitter::new(&mut f);
        let x = e.iconst_in(c, 10, 32);
        let y = e.iconst_in(a, 20, 32);
        let z = e.iconst_in(d, 30, 32);
        let x_inst = definition(e.func, x);
        let nested = e.iconst_in(x_inst, 40, 32);
        let sum = e.emit_before(c, Opcode::Iadd, &[x, y], &[], ty);
        let store = e.emit_before_store(c, sum, p[0]);
        // 使用关系不等待提交；墓碑保留锚点，不能丢失挂在它前面的指令。
        assert_eq!(e.func.use_lists.use_count(sum), 1);
        e.kill(a);
        let expected = vec![
            definition(e.func, y),
            a,
            definition(e.func, nested),
            x_inst,
            definition(e.func, sum),
            store,
            c,
        ];
        let next_expected = vec![definition(e.func, z), d];
        e.commit();
        assert_eq!(e.func.dfg.block(entry).inst_order, expected);
        assert_eq!(e.func.dfg.block(next).inst_order, next_expected);
        let extra = e.iconst_in(c, 50, 32);
        let extra = definition(e.func, extra);
        e.commit();
        assert_eq!(
            e.func.dfg.block(entry).inst_order[expected.len() - 1],
            extra
        );
        assert_eq!(e.func.dfg.block(entry).inst_order.last(), Some(&c));
        drop(e);
        for inst in expected.into_iter().filter(|&inst| inst != a) {
            assert_eq!(f.dfg.inst_data(inst).loc.as_ref(), Some(&location));
        }
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    #[test]
    fn failed_rewrite_preserves_order_of_registered_instructions() {
        fn fail(f: &mut Function, at: Inst) -> Result<(), IrError> {
            let mut e = LimbEmitter::new(f);
            let value = e.iconst_in(at, 1, 32);
            e.emit_before(at, Opcode::Iadd, &[value, value], &[], TypeId::I32);
            Err(IrError::Internal("验证提前返回时的顺序提交".into()))
        }
        let mut b = FunctionBuilder::new(
            "failed_rewrite",
            TypeContext::new(),
            FunctionSignature::new(&[], &[]),
        );
        let entry = b.create_block_here();
        let anchor = b.const_int(2, TypeId::I32);
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        let anchor = definition(&f, anchor);
        assert!(fail(&mut f, anchor).is_err());
        assert_eq!(f.dfg.block(entry).inst_order.len(), 3);
        assert_eq!(f.dfg.block(entry).inst_order.last(), Some(&anchor));
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}
