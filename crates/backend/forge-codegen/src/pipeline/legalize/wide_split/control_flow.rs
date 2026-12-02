//! 分支条件的预规范化；宽整数主体的拆肢只面对普通比较指令。
use super::*;

/// 分支允许任意整数的非零条件；优化器可把 `icmp ne x, 0` 折成直接 `br x`。
/// 终结符不在普通指令列表中，必须先显式恢复布尔比较，再由通用比较路径检查全部肢。
/// 这里不截低肢，也不从宿主指针宽度推断条件位宽。
pub(super) fn normalize_branch_conditions(func: &mut Function, w: u32) -> ChangeSet {
    let before = IrSize::of(func);
    let branches: Vec<_> = func
        .dfg
        .blocks()
        .filter_map(|(block, _)| {
            let (cond, yes, yes_args, no, no_args) = func.dfg.term_branch(block)?;
            let ty = func.dfg.value_type(cond)?;
            is_wide_int(&func.types.borrow(), ty, w).then(|| {
                (
                    block,
                    cond,
                    ty,
                    yes,
                    yes_args.to_vec(),
                    no,
                    no_args.to_vec(),
                )
            })
        })
        .collect();
    for (block, cond, ty, yes, yes_args, no, no_args) in branches {
        let loc = func
            .dfg
            .inst_data(func.dfg.block_terminator(block).unwrap())
            .loc
            .clone();
        let bits = func.types.borrow().scalar_bits(ty).unwrap();
        let zero = if bits <= 128 {
            func.constants.intern_int(0, bits)
        } else {
            func.constants.intern_big(Big::from_i128(0))
        };
        let ci = func.make_inst(
            Opcode::Iconst,
            block,
            smallvec::smallvec![],
            smallvec::smallvec![Immediate::Const(zero)],
            &[ty],
            InstFlags::NONE,
        );
        let zero = func.dfg.inst_data(ci).results[0];
        let cmp = func.make_inst(
            Opcode::Icmp,
            block,
            smallvec::smallvec![cond, zero],
            smallvec::smallvec![Immediate::IntCC(IntCC::Ne)],
            &[TypeId::BOOL],
            InstFlags::NONE,
        );
        let flag = func.dfg.inst_data(cmp).results[0];
        func.dfg.inst_mut(ci).loc = loc.clone();
        func.dfg.inst_mut(cmp).loc = loc;
        func.branch(block, flag, yes, yes_args, no, no_args);
    }
    IrSize::of(func).delta_to(before, false)
}
