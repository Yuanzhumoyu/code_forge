//! 按源整数的有效位图展开计数和反转，不依赖目标有专用位操作指令。
use super::*;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Clz | Opcode::Ctz | Opcode::Popcnt | Opcode::Bitreverse | Opcode::Bswap
    )
}

fn reverse(e: &mut LimbEmitter<'_>, at: Inst, a: &Limbs, w: u32, bits: u32, op: Opcode) -> Limbs {
    let ty = e.limb_ty(w);
    let zero = e.iconst_in(at, 0, w);
    let mut out: Limbs = std::iter::repeat_n(zero, a.len()).collect();
    // Bswap 每次搬一个字节；Bitreverse 每次搬一位。分组在源/目标肢界处再
    // 切片，因此不要求字节数是肢大小的倍数，也不依赖内存端序。
    let unit = if op == Opcode::Bswap { 8 } else { 1 };
    for group in 0..bits / unit {
        let src = group * unit;
        let dst = bits - unit - src;
        let mut offset = 0;
        while offset < unit {
            let s = src + offset;
            let d = dst + offset;
            let take = (unit - offset).min(w - s % w).min(w - d % w);
            let mut value = a[(s / w) as usize];
            if !s.is_multiple_of(w) {
                let sh = e.iconst_in(at, u64::from(s % w), w);
                value = e.emit_before(at, Opcode::Ushr, &[value, sh], &[], ty);
            }
            value = arith::normalize_top(e, at, value, take, w);
            if !d.is_multiple_of(w) {
                let sh = e.iconst_in(at, u64::from(d % w), w);
                value = e.emit_before(at, Opcode::Ishl, &[value, sh], &[], ty);
            }
            let k = (d / w) as usize;
            out[k] = e.emit_before(at, Opcode::Bor, &[out[k], value], &[], ty);
            offset += take;
        }
    }
    out
}

pub(super) fn rewrite(
    e: &mut LimbEmitter<'_>,
    parts: &mut forge_ir::entity::map::SecondaryMap<Value, Limbs>,
    at: Inst,
    w: u32,
) -> Result<(), IrError> {
    let inst = e.func.dfg.inst_data(at).clone();
    let (src, dst) = (inst.operands[0], inst.results[0]);
    let ty = e.func.dfg.value_type(src).unwrap();
    let bits = e.func.types.borrow().scalar_bits(ty).unwrap();
    if !e.func.types.borrow().is_int(ty) || e.func.dfg.value_type(dst) != Some(ty) {
        return Err(IrError::Verify("位操作要求同类型整数操作数和结果".into()));
    }
    if inst.opcode == Opcode::Bswap && !bits.is_multiple_of(8) {
        return Err(IrError::Verify("bswap 要求整字节整数位宽".into()));
    }
    let input = if bits > w {
        parts.get(src).unwrap().clone()
    } else {
        ext_from_narrow(e, at, src, w, 1, false, bits)
    };
    let result = if matches!(inst.opcode, Opcode::Bitreverse | Opcode::Bswap) {
        reverse(e, at, &input, w, bits, inst.opcode)
    } else {
        bitcount::lower(e, at, &input, w, bits, inst.opcode)
    };
    if bits > w {
        parts.insert(dst, result);
    } else {
        let result = reduce_narrow(e, at, &result, w, ty);
        e.func.replace_all_uses(dst, result);
    }
    Ok(())
}
