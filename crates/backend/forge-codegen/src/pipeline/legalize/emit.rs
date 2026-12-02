//! 标量合法化共用的发射器：保留源位置，支持锚点前插入和 CFG 块末尾追加。
use forge_ir::*;

pub(super) struct Emit<'a> {
    pub f: &'a mut Function,
    source: Inst,
    placement: Placement,
}
#[derive(Clone, Copy)]
enum Placement {
    Before(Inst),
    After(Inst),
    End(Block),
}
impl<'a> Emit<'a> {
    pub fn before(f: &'a mut Function, at: Inst) -> Self {
        Self {
            f,
            source: at,
            placement: Placement::Before(at),
        }
    }
    pub fn end(f: &'a mut Function, block: Block, source: Inst) -> Self {
        Self {
            f,
            source,
            placement: Placement::End(block),
        }
    }
    /// 调用结果必须在调用完成后拆分，游标随每条新指令前进以保持定义顺序。
    pub fn after(f: &'a mut Function, at: Inst) -> Self {
        Self {
            f,
            source: at,
            placement: Placement::After(at),
        }
    }
    fn block(&self) -> Block {
        match self.placement {
            Placement::Before(at) | Placement::After(at) => self.f.dfg.inst_data(at).block,
            Placement::End(block) => block,
        }
    }
    /// CFG 展开显式切换追加位置，不需要构造临时锚点指令。
    pub fn set_block(&mut self, block: Block) {
        self.placement = Placement::End(block);
    }
    fn mark_term(&mut self) {
        let term = self.f.dfg.block_terminator(self.block()).unwrap();
        self.f.dfg.inst_mut(term).loc = self.f.dfg.inst_data(self.source).loc.clone();
    }
    pub fn jump(&mut self, target: Block, args: impl AsRef<[Value]>) {
        self.f.jump(self.block(), target, args);
        self.mark_term();
    }
    pub fn branch(
        &mut self,
        cond: Value,
        yes: Block,
        yes_args: impl AsRef<[Value]>,
        no: Block,
        no_args: impl AsRef<[Value]>,
    ) {
        self.f
            .branch(self.block(), cond, yes, yes_args, no, no_args);
        self.mark_term();
    }
    fn place(&mut self, id: Inst) {
        self.f.dfg.inst_mut(id).loc = self.f.dfg.inst_data(self.source).loc.clone();
        let (at, after) = match self.placement {
            Placement::Before(at) => (at, false),
            Placement::After(at) => (at, true),
            Placement::End(_) => return,
        };
        let block = self.block();
        let order = &mut self.f.dfg.block_mut(block).inst_order;
        assert_eq!(order.pop(), Some(id));
        // 终结符不在 inst_order 中；在其前插入等价于追加到普通指令末尾。
        let index = order.iter().position(|&i| i == at).unwrap_or(order.len());
        order.insert(index + usize::from(after), id);
        if after {
            self.placement = Placement::After(id);
        }
    }
    pub fn value(&mut self, op: Opcode, args: &[Value], imms: &[Immediate], ty: TypeId) -> Value {
        let block = self.block();
        let id = self.f.make_inst(
            op,
            block,
            args.iter().copied().collect(),
            imms.iter().cloned().collect(),
            &[ty],
            InstFlags::NONE,
        );
        self.place(id);
        self.f.dfg.inst_data(id).results[0]
    }
    /// 复用按块末尾发射的对象算法，再把整个批次按原顺序移到当前锚点。
    /// 对象复制可以产生多条指令，逐条直接前插会破坏其定义和使用关系。
    pub fn append<T>(&mut self, make: impl FnOnce(&mut Function, Block) -> T) -> T {
        let block = self.block();
        let tail = self.f.dfg.block(block).inst_order.len();
        let result = make(self.f, block);
        let generated = self.f.dfg.block_mut(block).inst_order.split_off(tail);
        for id in generated {
            self.f.dfg.block_mut(block).inst_order.push(id);
            self.place(id);
        }
        result
    }
    /// 写入私有物化对象；浮点标量与向量沿用各自的访存类型，不借用宿主宽度。
    pub fn store(&mut self, value: Value, address: Value) {
        let ty = self.f.dfg.value_type(value).expect("stored value type");
        let op = if self.f.types.borrow().is_float(ty) {
            Opcode::Fstore
        } else {
            Opcode::Store
        };
        let id = self.f.make_inst(
            op,
            self.block(),
            smallvec::smallvec![value, address],
            smallvec::smallvec![],
            &[],
            InstFlags::SIDE_EFFECT,
        );
        self.place(id);
    }
    pub fn big(&mut self, v: Big, ty: TypeId) -> Value {
        let bits = self.f.types.scalar_bits(ty).unwrap();
        let cid = if bits <= 128 {
            self.f.constants.intern_int(v.trunc_to_u128() as i128, bits)
        } else {
            self.f.constants.intern_big(v.truncate_to_bits(bits))
        };
        self.value(Opcode::Iconst, &[], &[Immediate::Const(cid)], ty)
    }
    pub fn constant(&mut self, v: u32, ty: TypeId) -> Value {
        self.big(Big::from_u64(u64::from(v)), ty)
    }
    pub fn pow2(&mut self, bit: u32, ty: TypeId) -> Value {
        self.big(Big::from_u64(1) << bit as usize, ty)
    }
    pub fn mask(&mut self, bits: u32, ty: TypeId) -> Value {
        self.big((Big::from_u64(1) << bits as usize) - Big::from_u64(1), ty)
    }
    pub fn binary(&mut self, op: Opcode, a: Value, b: Value, ty: TypeId) -> Value {
        self.value(op, &[a, b], &[], ty)
    }
    pub fn compare(&mut self, cc: IntCC, a: Value, b: Value) -> Value {
        self.value(Opcode::Icmp, &[a, b], &[Immediate::IntCC(cc)], TypeId::BOOL)
    }
    pub fn select(&mut self, c: Value, a: Value, b: Value, ty: TypeId) -> Value {
        self.value(Opcode::Select, &[c, a, b], &[], ty)
    }
    pub fn resize(&mut self, value: Value, to: TypeId, signed: bool) -> Value {
        let from = self.f.dfg.value_type(value).unwrap();
        let a = self.f.types.scalar_bits(from).unwrap();
        let b = self.f.types.scalar_bits(to).unwrap();
        if a == b {
            return value;
        }
        self.value(
            if a > b {
                Opcode::Ireduce
            } else if signed {
                Opcode::Sextend
            } else {
                Opcode::Uextend
            },
            &[value],
            &[Immediate::Type(to)],
            to,
        )
    }
    /// 私有对象交换同宽位模式。整数侧可拆成任意数量计算肢，浮点侧按目标
    /// 存储格式访问；两次访问使用相同端序和最大对齐，不假设能跨寄存器直接搬移。
    pub fn reinterpret(&mut self, value: Value, to: TypeId) -> Value {
        let from = self.f.dfg.value_type(value).unwrap();
        let (align, to_float) = {
            let t = self.f.types.borrow();
            assert_eq!(t.scalar_bits(from), t.scalar_bits(to));
            (t.alignment(from).max(t.alignment(to)), t.is_float(to))
        };
        let slot = self.value(
            Opcode::Alloca,
            &[],
            &AllocaInfo {
                element: from,
                count: 1,
                align,
                address_space: 0,
            }
            .immediates(),
            TypeId::PTR,
        );
        self.store(value, slot);
        self.value(
            if to_float {
                Opcode::Fload
            } else {
                Opcode::Load
            },
            &[slot],
            &[],
            to,
        )
    }
}
