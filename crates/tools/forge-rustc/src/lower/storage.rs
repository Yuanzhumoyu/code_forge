//! 内存表示与 SSA 类型分离：bool 在内存占一字节，窄聚合不能扩大到 ABI 载体宽度。
use super::*;

#[cfg(test)]
mod tests;

/// i1 是计算类型，Rust bool 的内存表示是 u8。不得读取后面的 padding/相邻对象。
pub(super) fn load_bool(b: &mut FunctionBuilder, addr: Value) -> Value {
    let byte = b.load(addr, TypeId::I8);
    b.ireduce(byte, TypeId::BOOL)
}

pub(super) fn store_bool(b: &mut FunctionBuilder, value: Value, addr: Value) {
    let source = b.value_type(value).expect("bool value has a type");
    let byte = if source == TypeId::BOOL {
        b.uextend(value, TypeId::I8)
    } else if source == TypeId::I8 {
        value
    } else {
        b.ireduce(value, TypeId::I8)
    };
    b.store(byte, addr);
}

/// 按字节组装低对齐整数表示；对象对齐小于寄存器宽度时不能直接 load/store。
/// 位移来自目标端序，地址运算独立采用目标 usize。
pub(super) fn load_integer(
    b: &mut FunctionBuilder,
    size_ty: TypeId,
    addr: Value,
    ty: TypeId,
    bytes: u64,
    endian: Endianness,
) -> Value {
    if bytes == 1 {
        return b.load(addr, TypeId::I8);
    }
    let mut value = b.const_int(0, ty);
    for i in 0..bytes {
        let at = super::pointer::offset_pointer(b, size_ty, addr, i);
        let byte = b.load(at, TypeId::I8);
        let byte = b.uextend(byte, ty);
        let index = if endian == Endianness::Little {
            i
        } else {
            bytes - i - 1
        };
        let shift = b.const_int(index * 8, ty);
        let part = b.ishl(byte, shift);
        value = b.bor(value, part);
    }
    value
}

pub(super) fn store_integer(
    b: &mut FunctionBuilder,
    size_ty: TypeId,
    addr: Value,
    value: Value,
    bytes: u64,
    endian: Endianness,
) {
    if bytes == 1 {
        b.store(value, addr);
        return;
    }
    let ty = b
        .value_type(value)
        .expect("integer representation has a type");
    for i in 0..bytes {
        let index = if endian == Endianness::Little {
            i
        } else {
            bytes - i - 1
        };
        let shift = b.const_int(index * 8, ty);
        let part = b.ushr(value, shift);
        let byte = b.ireduce(part, TypeId::I8);
        let at = super::pointer::offset_pointer(b, size_ty, addr, i);
        b.store(byte, at);
    }
}

/// 交换完整对象表示，包含 padding，但绝不访问对象之外的字节。
/// 调用者保证两对象不重叠；字节访问不额外要求指针对齐，循环采用目标 usize。
/// size 为零时不访存，允许 ZST 使用无可访问存储的非空指针。
pub(super) fn swap_bytes(b: &mut FunctionBuilder, size_ty: TypeId, a: Value, c: Value, size: u64) {
    let entry = b.current_block();
    let (head, index) = b.create_block_with_tys(&[size_ty]);
    let body = b.create_block();
    let done = b.create_block();
    b.switch_to_block(entry);
    let zero = b.const_int(0, size_ty);
    let one = b.const_int(1, size_ty);
    let limit = b.const_int(i128::from(size), size_ty);
    b.jump(head, &[zero]);
    b.switch_to_block(head);
    let more = b.icmp(IntCC::Ult, index[0], limit);
    b.branch(more, body, &[], done, &[]);
    b.switch_to_block(body);
    let a = b.gep(a, &[index[0]], TypeId::I8);
    let c = b.gep(c, &[index[0]], TypeId::I8);
    let av = b.load(a, TypeId::I8);
    let cv = b.load(c, TypeId::I8);
    b.store(cv, a);
    b.store(av, c);
    let next = b.iadd(index[0], one);
    b.jump(head, &[next]);
    b.switch_to_block(done);
}

/// 局部与临时对象共享显式分配契约。字节数和对齐取 rustc 目标布局，
/// Alloca 仅预留静态帧对象；运行到循环内的取址也不会重复扣减 SP。
pub(super) fn allocate_object(
    b: &mut FunctionBuilder,
    size: u64,
    align: u64,
) -> Result<Value, ForgeError> {
    let align = u32::try_from(align)
        .map_err(|_| ForgeError::Message("stack alignment too large".into()))?;
    if !align.is_power_of_two() {
        return Err(ForgeError::Message(
            "stack alignment must be a positive power of two".into(),
        ));
    }
    Ok(b.alloca_aligned(TypeId::I8, size, align))
}

/// 标量局部用 `alloca <ty>, count 1`，而不是 `alloca i8, count N`。
///
/// mem2reg 只提升 `count == 1` 且所有访问与元素类型一致的分配；逐字节缓冲
/// （`alloca i8, count 8`）会被拒绝提升，循环归纳变量等因此常驻栈槽。对象
/// 仍由目标布局决定大小/对齐（元素宽度必须与对象字节数一致）。bool 的访问
/// 走 i8（`store_bool`/`load_bool`），所以用 I8 作为元素。
pub(super) fn allocate_local(
    b: &mut FunctionBuilder,
    ty: TypeId,
    size: u64,
    align: u64,
) -> Result<Value, ForgeError> {
    let element = if ty == TypeId::BOOL {
        (size == 1).then_some(TypeId::I8)
    } else if !ty.is_ptr() && !ty.is_vector() && (ty.is_int() || ty.is_float()) {
        let bits = b.type_ctx().scalar_bits(ty);
        (matches!(bits, Some(8 | 16 | 32 | 64)) && u64::from(b.type_ctx().size_bytes(ty)) == size)
            .then_some(ty)
    } else {
        None
    };
    match element {
        Some(element) => allocate_typed_object(b, element, align),
        None => allocate_object(b, size, align),
    }
}

/// `alloca <element>, count 1`，对齐沿用调用方给出的目标布局值。
fn allocate_typed_object(
    b: &mut FunctionBuilder,
    element: TypeId,
    align: u64,
) -> Result<Value, ForgeError> {
    let align = u32::try_from(align)
        .map_err(|_| ForgeError::Message("stack alignment too large".into()))?;
    if !align.is_power_of_two() {
        return Err(ForgeError::Message(
            "stack alignment must be a positive power of two".into(),
        ));
    }
    Ok(b.alloca_aligned(element, 1, align))
}
