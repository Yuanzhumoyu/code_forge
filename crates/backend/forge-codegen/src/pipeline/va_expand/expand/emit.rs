//! 变参展开共用的有类型 IR 构造器；槽步长和游标状态由调用者决定。
use forge_ir::*;

/// `[ap + off] = val`（偏移 0 时直接用 `ap`，省一条 add）。
pub(super) fn store_at(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    val: Value,
    off: u32,
    ap: Value,
) {
    let addr = if off == 0 {
        ap
    } else {
        let off_v = mk_iconst(func, b, out, i64::from(off));
        mk_binop(func, b, out, Opcode::Iadd, ap, off_v, TypeId::PTR)
    };
    mk_store(func, b, out, val, addr);
}

/// 地址偏移常量按目标指针宽度；游标字段的常量应显式使用 mk_const。
pub(super) fn mk_iconst(func: &mut Function, b: Block, out: &mut Vec<Inst>, v: i64) -> Value {
    let bits = func.types.borrow().data_layout.pointer_size(0) * 8;
    let ty = func.types.int_ty(bits);
    mk_const(func, b, out, v, ty)
}

pub(super) fn mk_const(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    v: i64,
    ty: TypeId,
) -> Value {
    let bits = func
        .types
        .borrow()
        .scalar_bits(ty)
        .expect("integer constant");
    let cid = func.constants.intern_int(v as i128, bits);
    let ci = func.make_inst(
        Opcode::Iconst,
        b,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Const(cid)],
        &[ty],
        InstFlags::NONE,
    );
    let r = func.dfg.inst_data(ci).results[0];
    out.push(ci);
    r
}

pub(super) fn mk_binop(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    op: Opcode,
    a: Value,
    c: Value,
    ty: TypeId,
) -> Value {
    let i = func.make_inst(
        op,
        b,
        smallvec::smallvec![a, c],
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    let r = func.dfg.inst_data(i).results[0];
    out.push(i);
    r
}

pub(super) fn mk_load(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    addr: Value,
    ty: TypeId,
) -> Value {
    let i = func.make_inst(
        Opcode::Load,
        b,
        smallvec::smallvec![addr],
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    let r = func.dfg.inst_data(i).results[0];
    out.push(i);
    r
}

pub(super) fn mk_fload(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    addr: Value,
    ty: TypeId,
) -> Value {
    let i = func.make_inst(
        Opcode::Fload,
        b,
        smallvec::smallvec![addr],
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    let r = func.dfg.inst_data(i).results[0];
    out.push(i);
    r
}

pub(super) fn mk_store(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    val: Value,
    addr: Value,
) {
    let i = func.make_inst(
        Opcode::Store,
        b,
        smallvec::smallvec![val, addr],
        smallvec::smallvec![],
        &[],
        InstFlags::SIDE_EFFECT,
    );
    out.push(i);
}

pub(super) fn mk_select(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    cond: Value,
    a: Value,
    c: Value,
    ty: TypeId,
) -> Value {
    let i = func.make_inst(
        Opcode::Select,
        b,
        smallvec::smallvec![cond, a, c],
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    let r = func.dfg.inst_data(i).results[0];
    out.push(i);
    r
}

pub(super) fn mk_unop(
    func: &mut Function,
    b: Block,
    out: &mut Vec<Inst>,
    op: Opcode,
    v: Value,
    ty: TypeId,
) -> Value {
    let i = func.make_inst(
        op,
        b,
        smallvec::smallvec![v],
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    let r = func.dfg.inst_data(i).results[0];
    out.push(i);
    r
}
