//! 有类型的私有对象与外部精确字节传输；显式端序只反转元素内部字节，不颠倒 lane。
use super::*;

pub(super) fn slot(e: &mut Emit<'_>, ty: TypeId) -> Value {
    e.value(
        Opcode::Alloca,
        &[],
        &AllocaInfo {
            element: ty,
            count: 1,
            align: 0,
            address_space: 0,
        }
        .immediates(),
        TypeId::PTR,
    )
}

fn address(e: &mut Emit<'_>, base: Value, offset: u32) -> Value {
    if offset == 0 {
        return base;
    }
    let off = e.constant(offset, TypeId::PTR);
    e.binary(Opcode::Iadd, base, off, TypeId::PTR)
}

pub(super) fn scalar_load(e: &mut Emit<'_>, base: Value, ty: TypeId) -> Value {
    let op = if e.f.types.borrow().is_float(ty) {
        Opcode::Fload
    } else {
        Opcode::Load
    };
    e.value(op, &[base], &[], ty)
}

pub(super) fn load(e: &mut Emit<'_>, base: Value, ty: TypeId) -> Result<Vec<Value>, IrError> {
    let (element, count, bytes) = shape(e.f, ty)?;
    Ok((0..count)
        .map(|lane| {
            let at = address(e, base, lane as u32 * bytes);
            scalar_load(e, at, element)
        })
        .collect())
}

pub(super) fn store(
    e: &mut Emit<'_>,
    base: Value,
    ty: TypeId,
    values: &[Value],
) -> Result<(), IrError> {
    let (_, count, bytes) = shape(e.f, ty)?;
    if values.len() != count {
        return Err(IrError::Semantic("向量 lane 数不匹配".into()));
    }
    for (lane, &value) in values.iter().enumerate() {
        let at = address(e, base, lane as u32 * bytes);
        e.store(value, at);
    }
    Ok(())
}

pub(super) fn gather(e: &mut Emit<'_>, ty: TypeId, values: &[Value]) -> Result<Value, IrError> {
    let base = slot(e, ty);
    store(e, base, ty, values)?;
    Ok(e.value(Opcode::Load, &[base], &[], ty))
}

pub(super) fn zero(e: &mut Emit<'_>, ty: TypeId) -> Value {
    let bits = e.f.types.scalar_bits(ty).unwrap();
    let id = if bits <= 128 {
        e.f.constants.intern_bits(forge_ir::ir::constant::BitValue {
            bits: 0,
            width: bits,
        })
    } else {
        // 宽整数 lane 由后续 WideSplit 拆肢，零值也遵守常量池的宽值通道。
        e.f.constants.intern_big(Big::from_u64(0))
    };
    let op = if e.f.types.borrow().is_float(ty) {
        Opcode::Fconst
    } else {
        Opcode::Iconst
    };
    e.value(op, &[], &[Immediate::Const(id)], ty)
}

/// 标量机器选择可能只支持整数寄存器；浮点先按完整位模式选择，避免错用整数类。
pub(super) fn select(
    e: &mut Emit<'_>,
    condition: Value,
    yes: Value,
    no: Value,
    ty: TypeId,
) -> Value {
    if !e.f.types.borrow().is_float(ty) {
        return e.select(condition, yes, no, ty);
    }
    let raw = e.f.types.int_ty(e.f.types.scalar_bits(ty).unwrap());
    let yes = e.reinterpret(yes, raw);
    let no = e.reinterpret(no, raw);
    let selected = e.select(condition, yes, no, raw);
    e.reinterpret(selected, ty)
}

pub(super) fn copy(
    e: &mut Emit<'_>,
    src: Value,
    dst: Value,
    ty: TypeId,
    original: &Instruction,
    read: bool,
) -> Result<(), IrError> {
    let (_, count, bytes) = shape(e.f, ty)?;
    let native = e.f.types.borrow().data_layout.endianness;
    let big = original.mem_flags.contains(MemFlags::BIG_ENDIAN);
    let little = original.mem_flags.contains(MemFlags::LITTLE_ENDIAN);
    if big && little {
        return Err(IrError::Semantic("访存不能同时指定两种端序".into()));
    }
    let requested = if big {
        Endianness::Big
    } else if little {
        Endianness::Little
    } else {
        native
    };
    if native == requested {
        e.append(|f, block| {
            super::super::object_memory::copy(
                f,
                block,
                src,
                dst,
                count * bytes as usize,
                read.then_some(original),
                (!read).then_some(original),
            )
        });
    } else {
        for lane in 0..count as u32 {
            for byte in 0..bytes {
                let from = address(e, src, lane * bytes + byte);
                let to = address(e, dst, lane * bytes + bytes - 1 - byte);
                e.append(|f, block| {
                    let value = super::super::object_memory::load_byte(
                        f,
                        block,
                        from,
                        read.then_some(original),
                    );
                    super::super::object_memory::store_byte(
                        f,
                        block,
                        to,
                        value,
                        (!read).then_some(original),
                    );
                });
            }
        }
    }
    Ok(())
}
