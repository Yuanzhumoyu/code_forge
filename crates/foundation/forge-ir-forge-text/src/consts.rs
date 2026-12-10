//! 常量与操作数格式化。

use crate::prelude::*;

pub(crate) fn const_text(
    func: &Function,
    store: &TypeStore,
    cid: ConstId,
    ty: TypeId,
) -> Option<String> {
    let bv = func.constants.bits(cid)?;
    let ty_text = fmt_type(store, ty);
    if matches!(
        store.entry_opt(ty),
        Some(forge_ir::ir::types::TypeEntry::Float { .. })
    ) {
        Some(format!("const {ty_text} 0x{:X}", bv.bits))
    } else {
        Some(format!("const {ty_text} {}", bv.bits as i128))
    }
}

/// 操作数：常量定义内联成 `const <ty> <v>`，其余写 `%名字`。
pub(crate) fn operand(
    func: &Function,
    store: &TypeStore,
    v: Value,
    values: &SecondaryMap<Value, String>,
) -> String {
    if let Some(data) = func.dfg.value_data_opt(v)
        && let ValueDef::Inst(inst, _) = data.def
    {
        let inst = func.dfg.inst_data(inst);
        if matches!(inst.opcode, Opcode::Iconst | Opcode::Fconst)
            && let Some(Immediate::Const(cid)) = inst.immediates.first()
            && let Some(text) = const_text(func, store, *cid, data.ty)
        {
            return text;
        }
    }
    format!("%{}", value_name(values, v))
}
