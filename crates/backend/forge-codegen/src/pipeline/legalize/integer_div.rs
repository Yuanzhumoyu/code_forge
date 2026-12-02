//! 全位宽整数除法：用固定轮数的恢复余数循环统一目标行为。
//! 这里只建立整数语义 CFG，随后 WideSplit 把宽块参数和运算拆成实际计算肢。
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Udiv | Opcode::Urem | Opcode::Sdiv | Opcode::Srem
    )
}

pub(crate) struct IntegerDivPass;
impl<M: TargetMachine> LegalizePass<M> for IntegerDivPass {
    fn name(&self) -> &'static str {
        "integer-div"
    }
    fn run(&self, f: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let w = crate::pipeline::integer_caps::IntegerCaps::for_machine(ctx.machine)?.limb_bits();
        expand(f, w)
    }
}

/// 独立入口供模型测试覆盖计算肢、指针布局及源整数位宽的不同组合。
pub(super) fn expand(f: &mut Function, w: u32) -> Result<ChangeSet, IrError> {
    let before = IrSize::of(f);
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, d)| handles(d.opcode))
        .map(|(i, _)| i)
        .collect();
    for at in jobs {
        lower(f, at, w)?;
    }
    Ok(IrSize::of(f).delta_to(before, false))
}

struct Emit<'a> {
    f: &'a mut Function,
    block: Block,
    source: Inst,
}
impl Emit<'_> {
    fn value(&mut self, op: Opcode, args: &[Value], imms: &[Immediate], ty: TypeId) -> Value {
        let i = self.f.make_inst(
            op,
            self.block,
            args.iter().copied().collect(),
            imms.iter().cloned().collect(),
            &[ty],
            InstFlags::NONE,
        );
        self.f.dfg.inst_mut(i).loc = self.f.dfg.inst_data(self.source).loc.clone();
        self.f.dfg.inst_data(i).results[0]
    }
    fn constant(&mut self, value: i128, ty: TypeId) -> Value {
        let bits = self
            .f
            .types
            .borrow()
            .scalar_bits(ty)
            .expect("validated integer type");
        let cid = if bits <= 128 {
            self.f.constants.intern_int(value, bits)
        } else {
            // Big 存源位宽的无符号位图，尤其 -1 必须保留全部高位。
            self.f
                .constants
                .intern_big(Big::from_i128(value).truncate_to_bits(bits))
        };
        self.value(Opcode::Iconst, &[], &[Immediate::Const(cid)], ty)
    }
    fn binary(&mut self, op: Opcode, a: Value, b: Value, ty: TypeId) -> Value {
        self.value(op, &[a, b], &[], ty)
    }
    fn compare(&mut self, cc: IntCC, a: Value, b: Value) -> Value {
        self.value(Opcode::Icmp, &[a, b], &[Immediate::IntCC(cc)], TypeId::BOOL)
    }
    fn select(&mut self, cond: Value, a: Value, b: Value, ty: TypeId) -> Value {
        self.value(Opcode::Select, &[cond, a, b], &[], ty)
    }
    fn negate_if(&mut self, value: Value, mask: Value, ty: TypeId) -> Value {
        let x = self.binary(Opcode::Bxor, value, mask, ty);
        self.binary(Opcode::Isub, x, mask, ty)
    }
    fn mark_term(&mut self) {
        let term = self.f.dfg.block_terminator(self.block).unwrap();
        self.f.dfg.inst_mut(term).loc = self.f.dfg.inst_data(self.source).loc.clone();
    }
}

fn lower(f: &mut Function, at: Inst, w: u32) -> Result<(), IrError> {
    let d = f.dfg.inst_data(at).clone();
    let ([a, b], [result]) = (d.operands.as_slice(), d.results.as_slice()) else {
        return Err(IrError::Semantic(
            "integer division requires two operands and one result".into(),
        ));
    };
    let ty = f
        .dfg
        .value_type(*result)
        .ok_or_else(|| IrError::Semantic("division result type".into()))?;
    let bits = {
        let store = f.types.borrow();
        if !store.is_int(ty) || d.operands.iter().any(|v| f.dfg.value_type(*v) != Some(ty)) {
            return Err(IrError::Semantic(
                "integer division requires matching integer types".into(),
            ));
        }
        store.scalar_bits(ty).unwrap()
    };
    if bits > super::wide_split::MAX_WIDE_BITS {
        return Err(super::wide_shape_unsupported(
            "整数除法位宽超过实现上限 4096",
        ));
    }
    // 轮数是 N，必须能表示 N 本身；W=8、N=256 时不能把计数截成 0。
    // 计数与值、指针独立，更宽计数也交给 WideSplit，不要求宽物理寄存器。
    let count_ty = f.types.int_ty(w.max(u32::BITS - bits.leading_zeros()));
    // 循环算术用完整计算肢；8/16 位访存能力不意味着 ISA 有同宽减法。
    // 源位宽仍决定消费轮数和有效位掩码，最终结果才截回。
    let source_ty = ty;
    let ty = f.types.int_ty(bits.max(w));
    let signed = matches!(d.opcode, Opcode::Sdiv | Opcode::Srem);
    let continuation = f.split_block_before(at);
    let (body, p) = f.insert_block_before(continuation, &[ty, ty, ty, count_ty]);
    let (exit, _) = f.insert_block_before(continuation, &[]);
    let mut e = Emit {
        f,
        block: d.block,
        source: at,
    };
    let zero = e.constant(0, ty);
    let one = e.constant(1, ty);
    let mut extend = |v| {
        if bits < w {
            e.value(
                if signed {
                    Opcode::Sextend
                } else {
                    Opcode::Uextend
                },
                &[v],
                &[],
                ty,
            )
        } else {
            v
        }
    };
    let a = extend(*a);
    let b = extend(*b);
    let source_mask = if bits < w {
        Some(e.constant(((1u64 << bits) - 1) as i128, ty))
    } else {
        None
    };
    let count = e.constant(i128::from(bits), count_ty);
    let step = e.constant(1, count_ty);
    let count_zero = e.constant(0, count_ty);
    let sign_shift = e.constant(i128::from(bits - 1), count_ty);
    let remainder = matches!(d.opcode, Opcode::Urem | Opcode::Srem);
    let (ua, ub, sign) = if signed {
        let sign_position = e.constant(i128::from(bits.max(w) - 1), count_ty);
        let sa = e.binary(Opcode::Sshr, a, sign_position, ty);
        let sb = e.binary(Opcode::Sshr, b, sign_position, ty);
        let ua = e.negate_if(a, sa, ty);
        let ub = e.negate_if(b, sb, ty);
        let sign = if remainder {
            sa
        } else {
            e.binary(Opcode::Bxor, sa, sb, ty)
        };
        (ua, ub, Some(sign))
    } else {
        (a, b, None)
    };
    e.f.jump(e.block, body, [zero, zero, ua, count]);
    e.mark_term();
    e.block = body;
    // 每轮消费被除数最高位，商左移并附加本轮比较位。循环体大小 O(N/W)，
    // 运行 N 轮；不再为每一源位重复展开整个多肢除法。
    let bit = e.binary(Opcode::Ushr, p[2], sign_shift, ty);
    let r_shift = e.binary(Opcode::Ishl, p[0], step, ty);
    let r2 = e.binary(Opcode::Bor, r_shift, bit, ty);
    // r 是已消费前缀的余数。在最后一轮之前，前缀至多 N-1 位，
    // 因而 2*r+bit 不溢出 N 位；即使除数最高位置位或除数为 0 也成立。
    let ge = e.compare(IntCC::Uge, r2, ub);
    let sub = e.binary(Opcode::Isub, r2, ub, ty);
    let r = e.select(ge, sub, r2, ty);
    let q_shift = e.binary(Opcode::Ishl, p[1], step, ty);
    let q_bit = e.select(ge, one, zero, ty);
    let q = e.binary(Opcode::Bor, q_shift, q_bit, ty);
    let dividend = e.binary(Opcode::Ishl, p[2], step, ty);
    let dividend = if let Some(mask) = source_mask {
        e.binary(Opcode::Band, dividend, mask, ty)
    } else {
        dividend
    };
    let count = e.binary(Opcode::Isub, p[3], step, count_ty);
    let again = e.compare(IntCC::Ne, count, count_zero);
    e.f.branch(body, again, body, [r, q, dividend, count], exit, []);
    e.mark_term();
    e.block = exit;
    let mut value = if remainder { r } else { q };
    if let Some(sign) = sign {
        // 模运算自然覆盖 MIN / -1 = MIN，余数为 0。
        value = e.negate_if(value, sign, ty);
        if !remainder {
            // 无符号循环在 b=0 时给出全 1 商；有符号校正不能把它变成 +1。
            let is_zero = e.compare(IntCC::Eq, b, zero);
            let all_ones = e.constant(-1, ty);
            value = e.select(is_zero, all_ones, value, ty);
        }
    }
    if bits < w {
        value = e.value(Opcode::Ireduce, &[value], &[], source_ty);
    }
    e.f.jump(exit, continuation, []);
    e.mark_term();
    e.f.replace_all_uses(*result, value);
    e.f.kill_inst(at);
    Ok(())
}
