//! 整数访存按对象字节范围展开，计算肢宽不决定访问范围或地址宽度。
//! 肢始终按数值低位到高位排列；内存位置由目标端序和访问端序共同决定。
use super::*;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::ir::metadata::MetadataKind;

/// 非原生窄整数也复用相同的表示规则，例如 i24 的计算载体为 i32，访存仍为三字节。
pub(in crate::pipeline::legalize) fn widen_memory(
    func: &mut Function,
    anchor: Inst,
    bits: u32,
    w: u32,
) -> ChangeSet {
    let source = func.dfg.inst_data(anchor).clone();
    let mut e = LimbEmitter::new(func);
    if source.opcode == Opcode::Load {
        let value = load_limbs(&mut e, anchor, source.operands[0], w, bits)[0];
        let ty = e.limb_ty(bits);
        let result = e.emit_before(anchor, Opcode::Ireduce, &[value], &[], ty);
        e.func.replace_all_uses(source.results[0], result);
    } else {
        let ty = e.limb_ty(w);
        let value = e.emit_before(anchor, Opcode::Uextend, &[source.operands[0]], &[], ty);
        store_limbs(
            &mut e,
            anchor,
            &smallvec::smallvec![value],
            source.operands[1],
            w,
            bits,
        );
    }
    e.kill(anchor);
    ChangeSet {
        new_insts: e.created,
        new_values: e.created,
        new_consts: e.consts,
        sret: false,
    }
}

fn access_endian(e: &LimbEmitter<'_>, anchor: Inst) -> Endianness {
    let flags = e.func.dfg.inst_data(anchor).mem_flags;
    if flags.contains(MemFlags::BIG_ENDIAN) {
        Endianness::Big
    } else if flags.contains(MemFlags::LITTLE_ENDIAN) {
        Endianness::Little
    } else {
        e.func.types.borrow().data_layout.endianness
    }
}

fn address(e: &mut LimbEmitter<'_>, anchor: Inst, ptr: Value, offset: u32) -> Value {
    if offset == 0 {
        return ptr;
    }
    let off = e.iconst_ptr_in(anchor, u64::from(offset));
    e.ptr_add(anchor, ptr, off)
}

/// 附件里的 range、align、nonnull 等约束属于原值/原地址，不能照抄给子访问。
/// 保留可观察性、别名作用域和调试位置；子访问已显式处理端序。
fn inherit_access(e: &mut LimbEmitter<'_>, anchor: Inst, inst: Inst) {
    let source = e.func.dfg.inst_data(anchor).clone();
    let target = e.func.dfg.inst_mut(inst);
    target.mem_flags = source.mem_flags & !(MemFlags::BIG_ENDIAN | MemFlags::LITTLE_ENDIAN);
    target.flags = source.flags;
    target.loc = source.loc.clone();
    for metadata in source.metadata() {
        if matches!(
            metadata.kind,
            MetadataKind::DebugLoc | MetadataKind::AliasScope | MetadataKind::NoAlias
        ) {
            target.attach_metadata(metadata.clone());
        }
    }
}

fn load(e: &mut LimbEmitter<'_>, anchor: Inst, ptr: Value, ty: TypeId) -> Value {
    let value = e.emit_before(anchor, Opcode::Load, &[ptr], &[], ty);
    let ValueDef::Inst(inst, _) = e.func.dfg.value_def(value).unwrap() else {
        unreachable!()
    };
    inherit_access(e, anchor, *inst);
    value
}

/// 完整肢可用原生访问；尾肢、显式低对齐或异端序访问用字节组装。
/// 拆分 volatile 不提供原子性，但每个实际子访问都必须保持可观察。
pub(super) fn load_limbs(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    ptr: Value,
    w: u32,
    bits: u32,
) -> Limbs {
    let endian = access_endian(e, anchor);
    let native = e.func.types.borrow().data_layout.endianness;
    let unaligned = e
        .func
        .dfg
        .inst_data(anchor)
        .mem_flags
        .contains(MemFlags::UNALIGNED);
    let ty = e.limb_ty(w);
    let bytes = bits.div_ceil(8);
    let mut out = Limbs::new();
    for k in 0..limb_count(bits, w) {
        let low = k as u32 * w / 8;
        let used_bits = (bits - k as u32 * w).min(w);
        let count = used_bits.div_ceil(8);
        let offset = if endian == Endianness::Little {
            low
        } else {
            bytes - low - count
        };
        let mut value =
            if used_bits == w && endian == native && !unaligned && offset.is_multiple_of(count) {
                let at = address(e, anchor, ptr, offset);
                load(e, anchor, at, ty)
            } else {
                let mut accum = e.iconst_in(anchor, 0, w);
                for j in 0..count {
                    let at = address(e, anchor, ptr, offset + j);
                    let byte = load(e, anchor, at, TypeId::I8);
                    let byte = if w == 8 {
                        byte
                    } else {
                        e.emit_before(anchor, Opcode::Uextend, &[byte], &[], ty)
                    };
                    let shift = if endian == Endianness::Little {
                        j
                    } else {
                        count - j - 1
                    } * 8;
                    let shift = e.iconst_in(anchor, u64::from(shift), w);
                    let part = e.emit_before(anchor, Opcode::Ishl, &[byte, shift], &[], ty);
                    accum = e.emit_before(anchor, Opcode::Bor, &[accum, part], &[], ty);
                }
                accum
            };
        if used_bits < w {
            let mask = e.iconst_in(anchor, mask_of(used_bits), w);
            value = e.emit_before(anchor, Opcode::Band, &[value, mask], &[], ty);
        }
        out.push(value);
    }
    out
}

/// 新建所有子 store；调用方随后墓碑化原指令，避免残留原值的附件约束。
pub(super) fn store_limbs(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    values: &Limbs,
    ptr: Value,
    w: u32,
    bits: u32,
) {
    let endian = access_endian(e, anchor);
    let native = e.func.types.borrow().data_layout.endianness;
    let unaligned = e
        .func
        .dfg
        .inst_data(anchor)
        .mem_flags
        .contains(MemFlags::UNALIGNED);
    let ty = e.limb_ty(w);
    let bytes = bits.div_ceil(8);
    for (k, &value) in values.iter().enumerate() {
        let low = k as u32 * w / 8;
        let used_bits = (bits - k as u32 * w).min(w);
        let count = used_bits.div_ceil(8);
        let offset = if endian == Endianness::Little {
            low
        } else {
            bytes - low - count
        };
        if used_bits == w && endian == native && !unaligned && offset.is_multiple_of(count) {
            let at = address(e, anchor, ptr, offset);
            let inst = e.emit_before_store(anchor, value, at);
            inherit_access(e, anchor, inst);
        } else {
            // 清除末字节中不属于该整数的高位；绝不写到下一对象。
            let mask = e.iconst_in(anchor, mask_of(used_bits), w);
            let value = e.emit_before(anchor, Opcode::Band, &[value, mask], &[], ty);
            for j in 0..count {
                let shift = if endian == Endianness::Little {
                    j
                } else {
                    count - j - 1
                } * 8;
                let shift = e.iconst_in(anchor, u64::from(shift), w);
                let part = e.emit_before(anchor, Opcode::Ushr, &[value, shift], &[], ty);
                let byte = if w == 8 {
                    part
                } else {
                    e.emit_before(anchor, Opcode::Ireduce, &[part], &[], TypeId::I8)
                };
                let at = address(e, anchor, ptr, offset + j);
                let inst = e.emit_before_store(anchor, byte, at);
                inherit_access(e, anchor, inst);
            }
        }
    }
}
