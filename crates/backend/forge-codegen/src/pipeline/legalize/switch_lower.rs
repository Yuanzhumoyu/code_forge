//! 架构无关 `TermKind::Switch` 终结符合法化（Stage 3 通用性补完）。
//!
//! 将任意 `Switch(discr, default, [(v0, b0, a0), ...])` 降级为平衡二分比较跳转树
//! （仅依赖 `Iconst` + `Icmp(Eq/Slt)` + `Branch` + `Jump`），使任意发行或自定义 ISA
//! 无需手写 `[lower.Switch]` 规则即可端到端编译执行 `Switch` 终结符。

use forge_ir::ir::terminator::TermKind;
use forge_ir::*;
use smallvec::SmallVec;

/// 扫描函数内所有以 `TermKind::Switch` 终结的基本块，按需克隆并就地降级为二分比较树。
pub(crate) fn lower_switches(func: &Function, owned: &mut Option<Function>) -> bool {
    let view = owned.as_ref().unwrap_or(func);
    let switch_blocks: Vec<Block> = view
        .dfg
        .blocks()
        .filter_map(|(b, _)| (view.dfg.term_kind(b) == Some(TermKind::Switch)).then_some(b))
        .collect();
    if switch_blocks.is_empty() {
        return false;
    }
    let f = owned.get_or_insert_with(|| func.clone());
    for blk in switch_blocks {
        lower_single_switch(f, blk);
    }
    f.analysis_mut().invalidate();
    true
}

#[derive(Clone)]
struct SwitchCaseOwned {
    value: i64,
    target: Block,
    args: Vec<Value>,
}

fn lower_single_switch(f: &mut Function, blk: Block) {
    let Some(view) = f.dfg.term_switch(blk) else {
        return;
    };
    let discr = view.discriminant;
    let default_block = view.default_block;
    let default_args = view.default_args.to_vec();
    let mut cases: Vec<SwitchCaseOwned> = view
        .cases
        .iter()
        .map(|c| SwitchCaseOwned {
            value: c.value,
            target: c.target,
            args: c.args.to_vec(),
        })
        .collect();
    let discr_ty = f.dfg.value_type(discr).unwrap_or(TypeId::I64);
    let discr_bits = f.types.scalar_bits(discr_ty).unwrap_or(64);

    // 按有符号值升序排序并去重（保留首次声明的分支语义）。
    cases.sort_by_key(|c| c.value);
    cases.dedup_by_key(|c| c.value);

    emit_binary_tree(
        f,
        blk,
        discr,
        discr_ty,
        discr_bits,
        &cases,
        default_block,
        &default_args,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_binary_tree(
    f: &mut Function,
    cur_blk: Block,
    discr: Value,
    discr_ty: TypeId,
    discr_bits: u32,
    cases: &[SwitchCaseOwned],
    default_block: Block,
    default_args: &[Value],
) {
    if cases.is_empty() {
        f.jump(cur_blk, default_block, default_args);
        return;
    }
    if cases.len() == 1 {
        let c = &cases[0];
        let cond = emit_cmp_const(f, cur_blk, discr, discr_ty, discr_bits, IntCC::Eq, c.value);
        f.branch(
            cur_blk,
            cond,
            c.target,
            &c.args,
            default_block,
            default_args,
        );
        return;
    }

    let mid = cases.len() / 2;
    let pivot = &cases[mid];
    let left = &cases[..mid];
    let right = &cases[mid + 1..];

    let ne_blk = f.dfg.make_block();
    f.layout.block_order.push(ne_blk);

    let eq_cond = emit_cmp_const(
        f,
        cur_blk,
        discr,
        discr_ty,
        discr_bits,
        IntCC::Eq,
        pivot.value,
    );
    f.branch(cur_blk, eq_cond, pivot.target, &pivot.args, ne_blk, []);

    if left.is_empty() {
        emit_binary_tree(
            f,
            ne_blk,
            discr,
            discr_ty,
            discr_bits,
            right,
            default_block,
            default_args,
        );
        return;
    }
    if right.is_empty() {
        emit_binary_tree(
            f,
            ne_blk,
            discr,
            discr_ty,
            discr_bits,
            left,
            default_block,
            default_args,
        );
        return;
    }

    let left_blk = f.dfg.make_block();
    let right_blk = f.dfg.make_block();
    f.layout.block_order.push(left_blk);
    f.layout.block_order.push(right_blk);

    let lt_cond = emit_cmp_const(
        f,
        ne_blk,
        discr,
        discr_ty,
        discr_bits,
        IntCC::Slt,
        pivot.value,
    );
    f.branch(ne_blk, lt_cond, left_blk, [], right_blk, []);

    emit_binary_tree(
        f,
        left_blk,
        discr,
        discr_ty,
        discr_bits,
        left,
        default_block,
        default_args,
    );
    emit_binary_tree(
        f,
        right_blk,
        discr,
        discr_ty,
        discr_bits,
        right,
        default_block,
        default_args,
    );
}

fn emit_cmp_const(
    f: &mut Function,
    blk: Block,
    discr: Value,
    discr_ty: TypeId,
    discr_bits: u32,
    cc: IntCC,
    val: i64,
) -> Value {
    let cid = f.constants.intern_int(i128::from(val), discr_bits);
    let c_inst = f.make_inst(
        Opcode::Iconst,
        blk,
        SmallVec::new(),
        smallvec::smallvec![Immediate::Const(cid)],
        &[discr_ty],
        InstFlags::empty(),
    );
    let c_val = f.dfg.inst_data(c_inst).results[0];
    let cmp_inst = f.make_inst(
        Opcode::Icmp,
        blk,
        smallvec::smallvec![discr, c_val],
        smallvec::smallvec![Immediate::IntCC(cc)],
        &[TypeId::BOOL],
        InstFlags::empty(),
    );
    f.dfg.inst_data(cmp_inst).results[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowers_multi_case_switch_into_verified_binary_branch_tree() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "k")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("sw_test", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let b_neg = fb.create_block();
        let b_zero = fb.create_block();
        let b_ten = fb.create_block();
        let b_def = fb.create_block();

        fb.switch_to_block(entry);
        fb.switch(
            params[0],
            b_def,
            &[(-5, b_neg, &[]), (0, b_zero, &[]), (10, b_ten, &[])],
        );
        for (blk, ret_val) in [(b_neg, 100i64), (b_zero, 200), (b_ten, 300), (b_def, -1)] {
            fb.switch_to_block(blk);
            let c = fb.const_int(ret_val, TypeId::I64);
            fb.ret(&[c]);
        }
        let func = fb.finish().unwrap();
        let mut owned = None;
        assert!(lower_switches(&func, &mut owned));
        let lowered = owned.unwrap();
        assert!(
            !lowered
                .dfg
                .blocks()
                .any(|(b, _)| lowered.dfg.term_kind(b) == Some(TermKind::Switch)),
            "合法化后不得残留 TermKind::Switch"
        );
        forge_ir::Verifier::with_ctx(lowered.types.clone())
            .verify(&lowered)
            .expect("Switch 降级后的二分比较树必须通过完整 IR 校验");
    }
}
