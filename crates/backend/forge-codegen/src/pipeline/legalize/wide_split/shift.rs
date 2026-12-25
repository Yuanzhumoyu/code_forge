//! 按有效位宽移位。常量重排肢；动态量按二进制位逐级选择，不把高肢误判为越界。
use super::*;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Ishl | Opcode::Ushr | Opcode::Sshr | Opcode::Rotl | Opcode::Rotr
    )
}

/// 只把原生宽度、已知合法的常量移位留给 ISA；本模块生成的基本移位也满足此条件。
/// 以此收敛，而不是打上可被输入伪造的“已合法化”标志。
pub(super) fn needs_expansion(
    f: &Function,
    inst: &Instruction,
    w: u32,
    native_rotate: bool,
) -> bool {
    if !handles(inst.opcode) || inst.is_tombstone() {
        return false;
    }
    if matches!(inst.opcode, Opcode::Rotl | Opcode::Rotr) && !native_rotate {
        return true;
    }
    let width = inst
        .operands
        .first()
        .and_then(|v| f.dfg.value_type(*v))
        .and_then(|ty| f.types.borrow().scalar_bits(ty));
    let count_width = inst
        .operands
        .get(1)
        .and_then(|v| f.dfg.value_type(*v))
        .and_then(|ty| f.types.borrow().scalar_bits(ty));
    width != Some(w)
        || count_width != Some(w)
        || inst
            .operands
            .get(1)
            .and_then(|v| constant_of(f, *v))
            .is_none_or(|n| n >= u128::from(w))
}

/// 先将短顶肢的有效符号位扩到整肢；负值的补零区必须在右移前补齐。
fn signed_input(e: &mut LimbEmitter<'_>, at: Inst, a: &Limbs, w: u32, bits: u32) -> (Limbs, Value) {
    let ty = e.limb_ty(w);
    let mut a = a.clone();
    let top = a.last_mut().unwrap();
    let pad = w - arith::top_valid_bits(bits, w);
    if pad != 0 {
        let sh = e.iconst_in(at, u64::from(pad), w);
        let left = e.emit_before(at, Opcode::Ishl, &[*top, sh], &[], ty);
        *top = e.emit_before(at, Opcode::Sshr, &[left, sh], &[], ty);
    }
    let sh = e.iconst_in(at, u64::from(w - 1), w);
    let fill = e.emit_before(at, Opcode::Sshr, &[*top, sh], &[], ty);
    (a, fill)
}

fn shift_const(
    e: &mut LimbEmitter<'_>,
    at: Inst,
    a: &Limbs,
    amount: u64,
    op: Opcode,
    w: u32,
    bits: u32,
) -> Limbs {
    let ty = e.limb_ty(w);
    let zero = e.iconst_in(at, 0, w);
    let (input, fill) = if op == Opcode::Sshr {
        signed_input(e, at, a, w, bits)
    } else {
        (a.clone(), zero)
    };
    let mut out = Limbs::new();
    if amount >= u64::from(bits) {
        out.resize(a.len(), fill);
    } else {
        let k = (amount / u64::from(w)) as usize;
        let r = (amount % u64::from(w)) as u32;
        for i in 0..a.len() {
            let (main, cross, first, second) = if op == Opcode::Ishl {
                (
                    i.checked_sub(k)
                        .and_then(|j| input.get(j))
                        .copied()
                        .unwrap_or(zero),
                    i.checked_sub(k + 1)
                        .and_then(|j| input.get(j))
                        .copied()
                        .unwrap_or(zero),
                    Opcode::Ishl,
                    Opcode::Ushr,
                )
            } else {
                (
                    input.get(i + k).copied().unwrap_or(fill),
                    input.get(i + k + 1).copied().unwrap_or(fill),
                    Opcode::Ushr,
                    Opcode::Ishl,
                )
            };
            let value = if r == 0 {
                main
            } else if cross == zero {
                // 没有高阶肢可并入（单肢移位，或逻辑移位的高位补零）：补齐侧
                // 恒为 `0 << (w-r)`，再 OR 是死代码，且额外物化移位量/补零常量。
                let sh = e.iconst_in(at, u64::from(r), w);
                e.emit_before(at, first, &[main, sh], &[], ty)
            } else {
                let sh = e.iconst_in(at, u64::from(r), w);
                let a = e.emit_before(at, first, &[main, sh], &[], ty);
                let sh = e.iconst_in(at, u64::from(w - r), w);
                let b = e.emit_before(at, second, &[cross, sh], &[], ty);
                e.emit_before(at, Opcode::Bor, &[a, b], &[], ty)
            };
            out.push(value);
        }
    }
    // 右移的符号填充同样可能写入无效高位；任何结果都恢复规范位图。
    let top = out.last_mut().unwrap();
    *top = arith::normalize_top(e, at, *top, arith::top_valid_bits(bits, w), w);
    out
}

fn rotate_const(
    e: &mut LimbEmitter<'_>,
    at: Inst,
    a: &Limbs,
    amount: u64,
    op: Opcode,
    w: u32,
    bits: u32,
) -> Limbs {
    let n = amount % u64::from(bits);
    if n == 0 {
        return a.clone();
    }
    let (left, right) = if op == Opcode::Rotl {
        (n, u64::from(bits) - n)
    } else {
        (u64::from(bits) - n, n)
    };
    let l = shift_const(e, at, a, left, Opcode::Ishl, w, bits);
    let r = shift_const(e, at, a, right, Opcode::Ushr, w, bits);
    bitwise(e, at, &l, &r, w, bits, Opcode::Bor)
}

/// 计数有独立的类型位宽，不能借用被移位值的位宽或机器指针宽度。
struct ShiftCount<'a> {
    limbs: &'a Limbs,
    bits: u32,
}

fn shift_runtime(
    e: &mut LimbEmitter<'_>,
    at: Inst,
    a: &Limbs,
    amount: ShiftCount<'_>,
    op: Opcode,
    w: u32,
    bits: u32,
) -> Limbs {
    let rotate = matches!(op, Opcode::Rotl | Opcode::Rotr);
    let ty = e.limb_ty(w);
    let zero = e.iconst_in(at, 0, w);
    let one = e.iconst_in(at, 1, w);
    let mut result = a.clone();
    let mut distance = 1u64;
    // 逐级应用 2^k 位移动，选择位从移位量自己的类型读取。普通移位只需 log2(bits)
    // 级；剩余高位统一判越界。旋转的距离逐级模 bits，保留高肢的真实模贡献。
    let mut k = 0;
    while k < amount.bits && distance != 0 && (rotate || distance < u64::from(bits)) {
        let mut bit = amount.limbs[(k / w) as usize];
        if !k.is_multiple_of(w) {
            let sh = e.iconst_in(at, u64::from(k % w), w);
            bit = e.emit_before(at, Opcode::Ushr, &[bit, sh], &[], ty);
        }
        bit = e.emit_before(at, Opcode::Band, &[bit, one], &[], ty);
        let enabled = e.emit_before(
            at,
            Opcode::Icmp,
            &[bit, zero],
            &[Immediate::IntCC(IntCC::Ne)],
            TypeId::BOOL,
        );
        let shifted = if rotate {
            rotate_const(e, at, &result, distance, op, w, bits)
        } else {
            shift_const(e, at, &result, distance, op, w, bits)
        };
        result = select_wide(e, at, enabled, &shifted, &result, w, bits);
        distance = if rotate {
            (distance * 2) % u64::from(bits)
        } else {
            distance * 2
        };
        k += 1;
    }
    if !rotate && k < amount.bits {
        let mut high = zero;
        for (i, &limb) in amount.limbs.iter().enumerate().skip((k / w) as usize) {
            let mut value = limb;
            if i == (k / w) as usize && !k.is_multiple_of(w) {
                let sh = e.iconst_in(at, u64::from(k % w), w);
                value = e.emit_before(at, Opcode::Ushr, &[value, sh], &[], ty);
            }
            high = e.emit_before(at, Opcode::Bor, &[high, value], &[], ty);
        }
        let overflow = e.emit_before(
            at,
            Opcode::Icmp,
            &[high, zero],
            &[Immediate::IntCC(IntCC::Ne)],
            TypeId::BOOL,
        );
        let fill = shift_const(e, at, a, u64::from(bits), op, w, bits);
        result = select_wide(e, at, overflow, &fill, &result, w, bits);
    }
    result
}

pub(super) fn rewrite(
    e: &mut LimbEmitter<'_>,
    parts: &mut forge_ir::entity::map::SecondaryMap<Value, Limbs>,
    at: Inst,
    w: u32,
) -> Result<(), IrError> {
    let inst = e.func.dfg.inst_data(at).clone();
    let (src, count, dst) = (inst.operands[0], inst.operands[1], inst.results[0]);
    let ty = e.func.dfg.value_type(src).unwrap();
    let bits = e.func.types.borrow().scalar_bits(ty).unwrap();
    let count_ty = e.func.dfg.value_type(count).unwrap();
    let count_bits = e.func.types.borrow().scalar_bits(count_ty).unwrap();
    let input = if bits > w {
        parts.get(src).unwrap().clone()
    } else {
        ext_from_narrow(e, at, src, w, 1, false, bits)
    };
    let result = if let Some(n) = constant_of(e.func, count) {
        if matches!(inst.opcode, Opcode::Rotl | Opcode::Rotr) {
            rotate_const(
                e,
                at,
                &input,
                (n % u128::from(bits)) as u64,
                inst.opcode,
                w,
                bits,
            )
        } else {
            shift_const(
                e,
                at,
                &input,
                n.min(u128::from(bits)) as u64,
                inst.opcode,
                w,
                bits,
            )
        }
    } else {
        let amount = if count_bits > w {
            parts.get(count).unwrap().clone()
        } else {
            ext_from_narrow(e, at, count, w, 1, false, count_bits)
        };
        shift_runtime(
            e,
            at,
            &input,
            ShiftCount {
                limbs: &amount,
                bits: count_bits,
            },
            inst.opcode,
            w,
            bits,
        )
    };
    if bits > w {
        parts.insert(dst, result);
    } else {
        let result = reduce_narrow(e, at, &result, w, ty);
        e.func.replace_all_uses(dst, result);
    }
    Ok(())
}
