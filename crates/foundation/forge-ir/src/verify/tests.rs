use super::*;
use crate::ir::builder::FunctionBuilder;
use crate::ir::inst_flags::InstFlags;
use crate::ir::opcode::IntCC;
use crate::ir::types::{FunctionSignature, TypeContext};
use smallvec::SmallVec;

/// 墓碑规范形态：置了 `tombstone` 却留着附件/操作数 → `TombstoneNotCanonical`。
///
/// 只能 crate 内构造（字段 `pub(crate)`，crate 外没有"伪墓碑"这条路）。
#[test]
fn test_non_canonical_tombstone_reported() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("t", ctx.clone(), sig);
    let (_entry, _) = fb.create_entry_block();
    let v = fb.constant(7i32);
    fb.ret(&[v]);
    let mut func = fb.finish().expect("build");

    let inst = func
        .dfg
        .insts()
        .find(|(_, i)| i.opcode == Opcode::Iconst)
        .map(|(id, _)| id)
        .expect("iconst");
    {
        let i = func.dfg.inst_mut(inst);
        i.tombstone = true; // 绕过唯一实现：内容/附件原样留着
    }

    let mut verifier = Verifier::with_ctx(ctx);
    let errs = verifier.verify(&func).expect_err("伪墓碑必须上报");
    assert!(
            errs.iter().any(|e| matches!(
                e,
                VerifyError::TombstoneNotCanonical { inst: i, what } if *i == inst && what == "immediates"
            )),
            "应报 TombstoneNotCanonical(immediates)：{errs:?}"
        );
}

#[test]
fn test_verify_valid_function() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    assert!(verifier.verify(&func).is_ok());
}

#[test]
fn test_verify_undefined_value() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();

    // Manually create an instruction with an undefined value
    let bad_val = Value(999);
    fb.func.dfg.make_inst(
        Opcode::Iadd,
        entry,
        smallvec::smallvec![bad_val, bad_val],
        SmallVec::new(),
        &[TypeId::I32],
        InstFlags::NONE,
    );

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&fb.func);
    assert!(result.is_err());
}

#[test]
fn test_verify_branch_condition() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, params) = fb.create_entry_block();
    let then_blk = fb.create_block();
    let else_blk = fb.create_block();
    let (merge_blk, _mp) = fb.create_block_with_params(&[(ctx.i32_ty(), "r")]);
    {
        fb.switch_to_block(entry);
        let cond = fb.icmp(IntCC::Sgt, params[0], params[0]);
        fb.branch(cond, then_blk, &[], else_blk, &[]);
    }
    {
        fb.switch_to_block(then_blk);
        fb.jump(merge_blk, &[params[0]]);
    }
    {
        fb.switch_to_block(else_blk);
        fb.jump(merge_blk, &[params[0]]);
    }
    {
        let merge_params = fb.func.dfg.block_param_values(merge_blk).to_vec();
        fb.switch_to_block(merge_blk);
        fb.ret(&[merge_params[0]]);
    }

    let mut verifier = Verifier::with_ctx(ctx.clone());
    assert!(verifier.verify(&fb.func).is_ok());
}

#[test]
fn test_verify_type_mismatch_binary_ops() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x"), (ctx.f64_ty(), "y")], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x"), (TypeId::F64, "y")]);
    fb.switch_to_block(entry);
    // builder 的 iadd 在 upcast 阶段即拒绝 i32/f64 混合（upcast 返回 None → panic），
    // 无法用于构造非法 IR；直接 make_inst 绕过 builder 检查，
    // 由 verify 的 check_operand_types 检测操作数类型不匹配。
    fb.func.dfg.make_inst(
        Opcode::Iadd,
        entry,
        smallvec::smallvec![params[0], params[1]],
        SmallVec::new(),
        &[TypeId::I32],
        InstFlags::NONE,
    );
    fb.ret(&[params[0]]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "type mismatch should be detected");
}

/// select cond 非 bool、sext 同位宽、icmp 操作数非整型、load 地址非指针
/// —— 新增语义检查应各自报对应错误。
#[test]
fn test_verify_opcode_semantics() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let a = fb.constant(1i32);
    let c = fb.constant(2i32);
    let f = fb.const_float(1.5f64.to_bits(), TypeId::F64);
    let f2 = fb.const_float(2.5f64.to_bits(), TypeId::F64);
    fb.ret(&[a]);

    // 1) select cond 用 i32 → SelectCondNotBool
    fb.func.dfg.make_inst(
        Opcode::Select,
        entry,
        smallvec::smallvec![a, a, c],
        SmallVec::new(),
        &[TypeId::I32],
        InstFlags::NONE,
    );
    // 2) sext i64 → i64（同位宽）→ ConversionBitWidthMismatch
    let i64v = fb.func.dfg.make_inst(
        Opcode::Iconst,
        entry,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Const(fb.func.constants.intern_int(1, 64))],
        &[TypeId::I64],
        InstFlags::NONE,
    );
    let i64r = fb.func.dfg.inst_results(i64v)[0];
    fb.func.dfg.make_inst(
        Opcode::Sextend,
        entry,
        smallvec::smallvec![i64r],
        SmallVec::new(),
        &[TypeId::I64],
        InstFlags::NONE,
    );
    // 3) icmp 操作数 float → IcmpOperandNotInt
    let _ = f;
    let _ = f2;
    fb.func.dfg.make_inst(
        Opcode::Icmp,
        entry,
        smallvec::smallvec![f, f2],
        smallvec::smallvec![crate::ir::immediate::Immediate::IntCC(
            crate::ir::opcode::IntCC::Sgt
        )],
        &[TypeId::BOOL],
        InstFlags::NONE,
    );
    // 4) load 地址非指针（i32）→ LoadAddrNotPointer
    fb.func.dfg.make_inst(
        Opcode::Load,
        entry,
        smallvec::smallvec![a],
        SmallVec::new(),
        &[TypeId::I32],
        InstFlags::NONE,
    );

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let errs = verifier.verify(&fb.func).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| matches!(e, VerifyError::SelectCondNotBool { .. })),
        "select cond: {:?}",
        errs
    );
    assert!(
        errs.iter()
            .any(|e| matches!(e, VerifyError::ConversionBitWidthMismatch { .. })),
        "sext width: {:?}",
        errs
    );
    assert!(
        errs.iter()
            .any(|e| matches!(e, VerifyError::IcmpOperandNotInt { .. })),
        "icmp category: {:?}",
        errs
    );
    assert!(
        errs.iter()
            .any(|e| matches!(e, VerifyError::LoadAddrNotPointer { .. })),
        "load addr: {:?}",
        errs
    );
}

#[test]
fn test_verify_operand_count_mismatch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();

    // Manually create iadd with too few operands
    let v = fb.constant(1i32);
    let _inst = fb.func.dfg.make_inst(
        Opcode::Iadd,
        entry,
        smallvec::smallvec![v], // only 1 operand, but iadd expects 2
        SmallVec::new(),
        &[TypeId::I32],
        InstFlags::NONE,
    );
    // Add ret to avoid PathWithoutReturn error
    let r = fb.constant(0i32);
    fb.ret(&[r]);

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&fb.func);
    assert!(result.is_err(), "operand count mismatch should be detected");
}

#[test]
fn test_verify_return_type_mismatch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty(), ctx.f64_ty()]); // 2 returns
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]); // only 1 return value, but signature expects 2
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "return type mismatch should be detected");
}

#[test]
fn test_verify_block_param_count_mismatch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    let (target, _) = fb.create_block_with_params(&[(TypeId::I32, "x"), (TypeId::I32, "y")]); // 2 params

    fb.switch_to_block(entry);
    fb.jump(target, &[]); // 0 args → should be 2
    fb.switch_to_block(target);
    let r = fb.constant(0i32);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        result.is_err(),
        "block param count mismatch should be detected"
    );
}

#[test]
fn test_verify_unreachable_block() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    let orphan = fb.create_block(); // created but never targeted
    // 孤儿块带指令（非空死块——P0-14 后只有近空死 merge 豁免，
    // 带指令的不可达块仍是错误）
    fb.switch_to_block(orphan);
    let dead1 = fb.constant(1i32);
    let dead2 = fb.constant(2i32);
    let _ = (dead1, dead2);
    fb.unreachable();

    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "unreachable block should be detected");
}

#[test]
fn test_verify_vconst_size_mismatch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    // <4 x f32> 应为 16 字节，恶意只给 8 字节（2 lane）——
    // 直接 emit 绕过 vconst_bytes 的 debug_assert 长度校验
    let ty = ctx.vector_ty(ctx.f32_ty(), 4);
    let cid = fb
        .func
        .constants
        .intern_vector(&[0u8; 8], Endianness::Little);
    let v = fb.emit1(
        crate::Opcode::Vconst,
        vec![],
        vec![crate::Immediate::Const(cid)],
        ty,
        crate::InstFlags::NONE,
    );
    fb.ret(&[v]); // 类型不匹配？ret 检查会拦——先不 ret 类型，用 i32 返回
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::InvalidImmediate { .. }))),
        "vconst size mismatch should be reported, got: {result:?}"
    );
}

#[test]
fn test_verify_fpext_wrong_direction() {
    // fpext 应扩展（src 位宽 < dst）；反向（double→float）报
    // ConversionBitWidthMismatch
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.f32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let d = fb.const_float(1.0f64.to_bits(), ctx.f64_ty());
    let v = fb.fpext(d, ctx.f32_ty()); // 错误方向：f64 → f32
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::ConversionBitWidthMismatch { .. }))),
        "fpext wrong direction should be reported, got: {result:?}"
    );
}

#[test]
fn test_verify_ptrtoint_src_not_ptr() {
    // ptrtoint 的源必须是指针；整数源报 ConversionBitWidthMismatch
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i64_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let a = fb.const_int(42, ctx.i64_ty());
    let v = fb.ptrtoint(a, ctx.i64_ty()); // 源是 i64 非指针
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::ConversionBitWidthMismatch { .. }))),
        "ptrtoint with non-ptr src should be reported, got: {result:?}"
    );
}

#[test]
fn test_verify_arith_flag_misuse() {
    // nsw 用在非 add/sub/mul/shl（如 and）→ InvalidImmediate；
    // exact 用在非 div/shift（如 add）→ InvalidImmediate
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let a = fb.const_int(1, ctx.i32_ty());
    let b = fb.const_int(2, ctx.i32_ty());
    let v = fb.emit1(
        crate::Opcode::Iadd,
        vec![a, b],
        vec![],
        ctx.i32_ty(),
        crate::InstFlags::EXACT, // exact 对 add 非法
    );
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::InvalidImmediate { .. }))),
        "exact on add should be reported, got: {result:?}"
    );
}

#[test]
fn test_verify_cmpxchg_bad_failure_ordering() {
    // cmpxchg 失败序不能是 release/acq_rel（LLVM LangRef）
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let p = fb.alloca(ctx.i32_ty(), 1);
    let c = fb.const_int(1, ctx.i32_ty());
    let n = fb.const_int(2, ctx.i32_ty());
    let v = fb.cmpxchg(
        p,
        c,
        n,
        crate::ir::opcode::Ordering::AcquireRelease,
        crate::ir::opcode::Ordering::AcquireRelease,
        false,
    );
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::InvalidImmediate { .. }))),
        "cmpxchg release failure ordering should be reported, got: {result:?}"
    );
}

#[test]
fn test_verify_result_count_mismatch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    let addr = fb.stack_addr(0);
    fb.store(v, addr); // Store 无结果
    fb.ret(&[]);
    // 恶意：给 store 指令错误地附加一个结果值
    let store_id = {
        let insts = &fb.func.dfg.insts;
        insts
            .iter()
            .position(|i| matches!(i.opcode, Opcode::Store))
            .map(|p| Inst(p as u32))
            .unwrap()
    };
    fb.func.dfg.inst_mut(store_id).results.push(v);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "result count mismatch should be detected");
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, VerifyError::ResultCountMismatch { .. })),
        "expected ResultCountMismatch, got: {errors:?}"
    );
}

#[test]
fn test_verify_dominance_violation() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    let blk_a = fb.create_block();
    let blk_b = fb.create_block();

    // Set up proper CFG: entry → blk_a or blk_b
    fb.switch_to_block(entry);
    let c = fb.constant(1i32);
    fb.branch(c, blk_a, &[], blk_b, &[]);

    // Create a value in blk_a
    fb.switch_to_block(blk_a);
    let val_a = fb.constant(1i32);
    fb.jump(blk_b, &[]);

    fb.switch_to_block(blk_b);
    let r = fb.constant(0i32);
    fb.ret(&[r]);
    let mut func = fb.finish().expect("build");

    // Corrupt: use val_a in entry (defined in blk_a) — dominance violation
    func.dfg.make_inst(
        Opcode::Iadd,
        entry,
        smallvec::smallvec![val_a, val_a],
        SmallVec::new(),
        &[TypeId::I32],
        InstFlags::NONE,
    );

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "dominance violation should be detected");
}

#[test]
fn test_verify_block_arg_type_mismatch_error() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.f64_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    // Target block expects f64 param
    let (target, _) = fb.create_block_with_params(&[(TypeId::F64, "x")]);

    fb.switch_to_block(entry);
    // Jump with i32 value — type mismatch: expect f64, found i32
    let val = fb.constant(1i32);
    fb.jump(target, &[val]);

    fb.switch_to_block(target);
    let r = fb.constant(0.0f64);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        result.is_err(),
        "block arg type mismatch should be detected"
    );
    // Verify the specific error
    if let Err(ref errors) = result {
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, VerifyError::BlockArgTypeMismatch { .. })),
            "expected BlockArgTypeMismatch, got: {:?}",
            errors
        );
    }
}

#[test]
fn test_verify_block_arg_type_match_pass() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    // Target block expects i32 param
    let (target, _) = fb.create_block_with_params(&[(TypeId::I32, "x")]);

    fb.switch_to_block(entry);
    let val = fb.constant(1i32);
    fb.jump(target, &[val]); // correct type

    fb.switch_to_block(target);
    fb.ret(&[val]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    // Correct param count and type should pass
    assert!(
        verifier.verify(&func).is_ok(),
        "correct jump args should pass"
    );
}

#[test]
fn test_verify_return_value_type_mismatch() {
    // 签名返回 i32，但 ret 传 i64 → ReturnValueTypeMismatch
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i64);
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let errs = verifier.verify(&func).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| matches!(e, VerifyError::ReturnValueTypeMismatch { .. })),
        "expected ReturnValueTypeMismatch, got: {:?}",
        errs
    );
}

#[test]
fn test_verify_return_value_type_match_pass() {
    // 签名返回 i32，ret 传 i32 → 通过（类型匹配）
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    assert!(verifier.verify(&func).is_ok());
}

#[test]
fn test_verify_inst_order_violation() {
    // 同块内 use 出现在定义之后（删除定义指令制造悬空 use）
    // → InstOrderViolation
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (entry, _) = fb.create_entry_block();
    fb.switch_to_block(entry);
    let a = fb.constant(1i32);
    let v1 = fb.iadd(a, a);
    let v2 = fb.iadd(v1, a);
    fb.ret(&[v2]);

    // 删除 v1 的定义指令 → v2 的 use 悬空（同块、定义在后）
    let def_inst = match fb.func.dfg.value_def(v1) {
        Some(ValueDef::Inst(i, _)) => *i,
        _ => panic!("v1 should be inst-defined"),
    };
    fb.func.dfg.remove_inst(def_inst);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let errs = verifier.verify(&func).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| matches!(e, VerifyError::InstOrderViolation { .. })),
        "expected InstOrderViolation, got: {:?}",
        errs
    );
}

#[test]
fn test_verify_multiple_entry_blocks() {
    // Create a function with two blocks that have no predecessors
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    let floating = fb.create_block(); // never targeted by any block

    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]);

    fb.switch_to_block(floating);
    let r1 = fb.constant(0i32);
    let r2 = fb.constant(1i32);
    let r = fb.iadd(r1, r2);
    fb.ret(&[r]);
    let func = fb.finish().expect("build");

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    // floating has no predecessors → should be detected as unreachable or multiple entry
    assert!(
        result.is_err(),
        "multiple entry-like blocks should be detected"
    );
}

#[test]
fn test_verify_value_def_mismatch() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    fb.switch_to_block(entry);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let mut func = fb.finish().expect("build");

    // Corrupt the DFG: add a value that points to a non-existent inst
    func.dfg.values.push(crate::ir::dfg::ValueData {
        def: crate::ir::dfg::ValueDef::Inst(Inst(99999), 0),
        ty: TypeId::I32,
    });

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "value def mismatch should be detected");
}

#[test]
fn test_verify_jump_to_nonexistent_block() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let entry = fb.create_block();
    let real_blk = fb.create_block();
    fb.switch_to_block(entry);
    fb.jump(real_blk, &[]);
    fb.switch_to_block(real_blk);
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let mut func = fb.finish().expect("build");

    // Corrupt: set Jump target to a non-existent block
    func.jump(entry, Block(999), []);

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(
        result.is_err(),
        "jump to nonexistent block should be detected"
    );
}

#[test]
fn test_verify_use_list_inconsistency() {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
    let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
    let (_entry, _) = fb.create_entry_block();
    let v = fb.constant(42i32);
    fb.ret(&[v]);
    let mut func = fb.finish().expect("build");

    // Corrupt: add a bogus use entry referencing a non-existent inst
    func.use_lists.record_inst(Inst(99999), &[v]);

    let mut verifier = Verifier::with_ctx(ctx.clone());
    let result = verifier.verify(&func);
    assert!(result.is_err(), "use-list inconsistency should be detected");
    if let Err(ref errors) = result {
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, VerifyError::UseListInconsistency { .. })),
            "expected UseListInconsistency, got: {:?}",
            errors
        );
    }
}
