//! 对象表示的精确字节操作。地址位宽来自 DataLayout，计算载体由调用者显式给出。
//! 未携带对齐证明的对象只按字节访问，不能把 ABI 寄存器宽度当成对象访问宽度。
use forge_ir::ir::dfg::Instruction;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::ir::metadata::MetadataKind;
use forge_ir::*;

/// 对象表示缺失只有一个诊断出口；绝不能以零字节伪造尚未物化的 SSA 值。
pub(super) fn missing_representation(message: &str) -> IrError {
    IrError::capability("AGG_LOAD_USE", message)
}

pub(super) fn constant(f: &mut Function, block: Block, value: u64, ty: TypeId) -> Value {
    let bits = f.types.borrow().scalar_bits(ty).expect("scalar carrier");
    let cid = f.constants.intern_int(i128::from(value), bits);
    emit(f, block, Opcode::Iconst, &[], &[Immediate::Const(cid)], ty)
}

fn emit(
    f: &mut Function,
    block: Block,
    op: Opcode,
    args: &[Value],
    imms: &[Immediate],
    ty: TypeId,
) -> Value {
    let inst = f.make_inst(
        op,
        block,
        smallvec::SmallVec::from_slice(args),
        smallvec::SmallVec::from_slice(imms),
        &[ty],
        InstFlags::NONE,
    );
    f.dfg.inst_data(inst).results[0]
}

pub(crate) fn offset(f: &mut Function, block: Block, base: Value, bytes: usize) -> Value {
    if bytes == 0 {
        return base;
    }
    let ty = f.dfg.value_type(base).expect("address type");
    let c = constant(f, block, bytes as u64, ty);
    emit(f, block, Opcode::Iadd, &[base, c], &[], ty)
}

/// 访问拆分后仅复制仍成立的属性；原值范围、原地址对齐不属于子访问。
fn attributes(f: &mut Function, inst: Inst, original: Option<&Instruction>) {
    let Some(original) = original else {
        return;
    };
    let data = f.dfg.inst_mut(inst);
    data.mem_flags = original.mem_flags & !(MemFlags::BIG_ENDIAN | MemFlags::LITTLE_ENDIAN);
    data.loc = original.loc.clone();
    for md in original.metadata() {
        if matches!(
            md.kind,
            MetadataKind::DebugLoc | MetadataKind::AliasScope | MetadataKind::NoAlias
        ) {
            data.attach_metadata(md.clone());
        }
    }
}

pub(super) fn load_byte(
    f: &mut Function,
    block: Block,
    addr: Value,
    original: Option<&Instruction>,
) -> Value {
    let value = emit(f, block, Opcode::Load, &[addr], &[], TypeId::I8);
    let ValueDef::Inst(inst, _) = *f.dfg.value_def(value).unwrap() else {
        unreachable!()
    };
    attributes(f, inst, original);
    value
}

pub(super) fn store_byte(
    f: &mut Function,
    block: Block,
    addr: Value,
    value: Value,
    original: Option<&Instruction>,
) {
    let inst = f.make_inst(
        Opcode::Store,
        block,
        smallvec::smallvec![value, addr],
        smallvec::smallvec![],
        &[],
        InstFlags::SIDE_EFFECT,
    );
    attributes(f, inst, original);
}

/// 从独立的值快照复制，不从可变外部对象延迟读取；读写两侧属性各自来自源操作。
pub(crate) fn copy(
    f: &mut Function,
    block: Block,
    src: Value,
    dst: Value,
    size: usize,
    read: Option<&Instruction>,
    write: Option<&Instruction>,
) {
    for i in 0..size {
        let from = offset(f, block, src, i);
        let to = offset(f, block, dst, i);
        let byte = load_byte(f, block, from, read);
        store_byte(f, block, to, byte, write);
    }
}

pub(super) fn write_bytes(
    f: &mut Function,
    block: Block,
    dst: Value,
    bytes: &[u8],
    original: Option<&Instruction>,
) {
    for (i, &byte) in bytes.iter().enumerate() {
        let addr = offset(f, block, dst, i);
        let value = constant(f, block, u64::from(byte), TypeId::I8);
        store_byte(f, block, addr, value, original);
    }
}

/// ABI 载体按其自身宽度解释字节；短尾补零在载体的高地址端。
/// 大端下短尾位于寄存器高位，与写入完整载体再读取对象前缀等价。
pub(super) fn load_word(
    f: &mut Function,
    block: Block,
    src: Value,
    count: usize,
    ty: TypeId,
) -> Value {
    let (bytes, endian) = {
        let s = f.types.borrow();
        (s.size_bytes(ty) as usize, s.data_layout.endianness)
    };
    assert!(count <= bytes);
    let mut result = constant(f, block, 0, ty);
    for i in 0..count {
        let addr = offset(f, block, src, i);
        let byte = load_byte(f, block, addr, None);
        let byte = if ty == TypeId::I8 {
            byte
        } else {
            emit(f, block, Opcode::Uextend, &[byte], &[], ty)
        };
        let index = if endian == Endianness::Little {
            i
        } else {
            bytes - i - 1
        };
        let shift = constant(f, block, (index * 8) as u64, ty);
        let part = emit(f, block, Opcode::Ishl, &[byte, shift], &[], ty);
        result = emit(f, block, Opcode::Bor, &[result, part], &[], ty);
    }
    result
}

pub(super) fn store_word(
    f: &mut Function,
    block: Block,
    dst: Value,
    value: Value,
    count: usize,
    original: Option<&Instruction>,
) {
    let ty = f.dfg.value_type(value).expect("word type");
    let (bytes, endian) = {
        let s = f.types.borrow();
        (s.size_bytes(ty) as usize, s.data_layout.endianness)
    };
    assert!(count <= bytes);
    for i in 0..count {
        let index = if endian == Endianness::Little {
            i
        } else {
            bytes - i - 1
        };
        let shift = constant(f, block, (index * 8) as u64, ty);
        let part = emit(f, block, Opcode::Ushr, &[value, shift], &[], ty);
        let byte = if ty == TypeId::I8 {
            part
        } else {
            emit(f, block, Opcode::Ireduce, &[part], &[], TypeId::I8)
        };
        let addr = offset(f, block, dst, i);
        store_byte(f, block, addr, byte, original);
    }
}

/// 浮点/向量通过私有槽转换对象表示；类型化访问保持值所在寄存器族，
/// 对外部 packed 地址仍只做字节访问，也不要求存在同宽整数寄存器。
fn typed_slot(f: &mut Function, block: Block, ty: TypeId) -> (Value, usize) {
    let bytes = f.types.borrow().size_bytes(ty) as usize;
    let align = f.types.borrow().alignment(ty);
    let (_, slot) = super::common::place_addr_of_slot(f, block, bytes, align);
    (slot, bytes)
}

/// 字段按存储大小组装，再恢复其类型；packed 浮点与指针不假定天然对齐。
pub(super) fn load_scalar(f: &mut Function, block: Block, addr: Value, ty: TypeId) -> Value {
    let float = f.types.borrow().is_float(ty);
    if float || f.types.borrow().is_vector(ty) {
        let (slot, bytes) = typed_slot(f, block, ty);
        copy(f, block, addr, slot, bytes, None, None);
        let op = if float { Opcode::Fload } else { Opcode::Load };
        return emit(f, block, op, &[slot], &[], ty);
    }
    let bytes = f.types.borrow().size_bytes(ty) as usize;
    let int = f.types.int_ty((bytes * 8) as u32);
    let value = load_word(f, block, addr, bytes, int);
    if int == ty {
        return value;
    }
    let store = f.types.borrow();
    let op = if store.is_ptr(ty) {
        Opcode::Inttoptr
    } else {
        Opcode::Ireduce
    };
    drop(store);
    emit(f, block, op, &[value], &[], ty)
}

pub(super) fn store_scalar(f: &mut Function, block: Block, addr: Value, value: Value) {
    let ty = f.dfg.value_type(value).unwrap();
    let float = f.types.borrow().is_float(ty);
    if float || f.types.borrow().is_vector(ty) {
        let (slot, bytes) = typed_slot(f, block, ty);
        f.make_inst(
            if float { Opcode::Fstore } else { Opcode::Store },
            block,
            smallvec::smallvec![value, slot],
            smallvec::smallvec![],
            &[],
            InstFlags::SIDE_EFFECT,
        );
        copy(f, block, slot, addr, bytes, None, None);
        return;
    }
    let bytes = f.types.borrow().size_bytes(ty) as usize;
    let int = f.types.int_ty((bytes * 8) as u32);
    let value = if ty == int {
        value
    } else {
        let store = f.types.borrow();
        let op = if store.is_ptr(ty) {
            Opcode::Ptrtoint
        } else {
            Opcode::Uextend
        };
        drop(store);
        emit(f, block, op, &[value], &[], int)
    };
    store_word(f, block, addr, value, bytes, None);
}
