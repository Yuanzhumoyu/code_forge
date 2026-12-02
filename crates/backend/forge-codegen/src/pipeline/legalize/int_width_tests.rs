//! `int_width` 的单元测试（从主文件搬出，见 `file_size_ratchet` 的规模上限）。

use super::*;
use crate::pipeline::legalize::{LegalizeCtx, LegalizeDriver};
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};

fn run_pass(func: &mut Function) -> ChangeSet {
    let machine = crate::arch::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    let mut lctx = LegalizeCtx::new(&machine, &registry, "win64".to_string(), Default::default());
    // 只跑本 pass：`scalar()` 批里 `wide_mem` 在前，会先把宽值搬进内存槽，
    // 于是 R3 再也看不到宽值（那是生产路径的正确行为，这里要单独测 R3 本身）。
    let driver = LegalizeDriver {
        passes: vec![Box::new(super::IntWidthPass)],
    };
    driver
        .run(func, &mut lctx)
        .expect("整数位宽补位 pass 必须成功")
}

/// **R2 就近升位**：`i3` 加法 ⇒ `zext`×2 + `i8` 加法 + `ireduce → i3`；
/// 且原链路（ret 的操作数）拿到的是**截回后的 i3 值**。
#[test]
fn r2_widens_i3_add_and_truncates_back() {
    let tc = TypeContext::new();
    let i3 = tc.int_ty(3);
    let sig = FunctionSignature::new(&[], &[i3]);
    let tcheck = tc.clone();
    let mut fb = FunctionBuilder::new("w3_add", tc, sig);
    fb.create_block_here();
    let a = fb.const_int(5, i3);
    let b = fb.const_int(3, i3);
    let sum = fb.iadd(a, b);
    fb.ret(&[sum]);
    let mut func = fb.finish().expect("i3 加法应能建起来");

    let cs = run_pass(&mut func);
    assert!(cs.total() > 0, "非原生位宽必须让 pass 动手：{cs:?}");

    let ops: Vec<Opcode> = func.dfg.insts().map(|(_, d)| d.opcode).collect();
    assert_eq!(
        ops.iter().filter(|o| **o == Opcode::Uextend).count(),
        2,
        "两个 i3 操作数各升位一次：{ops:?}"
    );
    assert_eq!(
        ops.iter().filter(|o| **o == Opcode::Ireduce).count(),
        1,
        "结果截回一次：{ops:?}"
    );
    // 加法本体现在应是 i8（8 ∈ x86 的 int_widths）。
    let add = func
        .dfg
        .insts()
        .find(|(_, d)| d.opcode == Opcode::Iadd)
        .expect("加法还在");
    let r = add.1.results[0];
    let ty = func.dfg.value_type(r).expect("结果有类型");
    assert_eq!(
        tcheck.borrow().scalar_bits(ty),
        Some(8),
        "加法结果应升到 i8"
    );
    // ret 的操作数应是 ireduce 的结果（i3），而不是 i8 的加法结果。
    let ret_operand = func
        .dfg
        .insts()
        .find(|(_, d)| d.opcode == Opcode::Ret)
        .and_then(|(_, d)| d.operands.first().copied())
        .expect("ret 有操作数");
    let ret_ty = func.dfg.value_type(ret_operand).expect("ret 操作数有类型");
    assert_eq!(tcheck.borrow().scalar_bits(ret_ty), Some(3), "ret 仍拿 i3");
}

/// 有符号比较用 `sext` 保留源类型符号；除法由独立的语义合法化处理。
#[test]
fn r2_uses_sext_for_signed_ops() {
    let tc = TypeContext::new();
    let i3 = tc.int_ty(3);
    let sig = FunctionSignature::new(&[], &[TypeId::BOOL]);
    let mut fb = FunctionBuilder::new("w3_signed_compare", tc, sig);
    fb.create_block_here();
    let a = fb.const_int(6, i3);
    let b = fb.const_int(2, i3);
    let q = fb.icmp(IntCC::Slt, a, b);
    fb.ret(&[q]);
    let mut func = fb.finish().expect("i3 有符号比较应能建起来");

    run_pass(&mut func);
    let ops: Vec<Opcode> = func.dfg.insts().map(|(_, d)| d.opcode).collect();
    assert!(
        ops.contains(&Opcode::Sextend),
        "有符号比较必须用 sext 升位：{ops:?}"
    );
    assert!(!ops.contains(&Opcode::Uextend), "不应混入 zext：{ops:?}");
}

/// **幂等**：跑第二遍不再产生任何改动（位宽已是原生、`ireduce` 不在可升位集合里）。
#[test]
fn int_width_pass_is_idempotent() {
    let tc = TypeContext::new();
    let i7 = tc.int_ty(7);
    let sig = FunctionSignature::new(&[], &[i7]);
    let mut fb = FunctionBuilder::new("w7_idem", tc, sig);
    fb.create_block_here();
    let a = fb.const_int(70, i7);
    let b = fb.const_int(9, i7);
    let s = fb.iadd(a, b);
    fb.ret(&[s]);
    let mut func = fb.finish().expect("i7 加法应能建起来");

    assert!(run_pass(&mut func).total() > 0, "第一遍必须动手");
    let second = run_pass(&mut func);
    assert_eq!(second.total(), 0, "第二遍不应再有改动：{second:?}");
}

/// Select 的候选值可以升位，条件必须保留 i1，包括候选值本身也是 i1 的情况。
#[test]
fn select_widening_keeps_boolean_condition_and_restores_result() {
    for bits in [1, 3, 7, 24, 48] {
        let types = TypeContext::new();
        let ty = types.int_ty(bits);
        let mut b = FunctionBuilder::new(
            "select_width",
            types,
            FunctionSignature::new(&[(TypeId::BOOL, "condition"), (ty, "a"), (ty, "b")], &[ty]),
        );
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let value = b.select(p[0], p[1], p[2]);
        b.ret(&[value]);
        let mut function = b.finish().unwrap();
        assert!(run_pass(&mut function).total() > 0);
        Verifier::with_ctx(function.types.clone())
            .verify(&function)
            .unwrap();
        let (_, select) = function
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::Select)
            .unwrap();
        assert_eq!(select.operands[0], p[0]);
        assert!(
            function
                .types
                .scalar_bits(function.dfg.value_type(select.results[0]).unwrap())
                .unwrap()
                > bits
        );
        assert_eq!(
            function
                .dfg
                .value_type(function.dfg.term_return_values(entry).unwrap()[0]),
            Some(ty)
        );
        assert_eq!(run_pass(&mut function).total(), 0);
    }
}

/// 计算升位后仍访问原对象范围；非整字节值不能扩大访问，也不能丢掉 volatile。
#[test]
fn integer_memory_width_is_independent_of_computation_width() {
    use forge_ir::ir::mem_flags::MemFlags;
    for bits in [1u32, 3, 7, 9, 24, 40, 63] {
        for flags in [MemFlags::NONE, MemFlags::VOLATILE] {
            let tc = TypeContext::new();
            let ty = tc.int_ty(bits);
            let mut b = FunctionBuilder::new("exact_memory", tc, FunctionSignature::new(&[], &[]));
            let (entry, _) = b.create_entry_block();
            b.switch_to_block(entry);
            // 无参数、alloca 或指针转换，确保访存本身能触发合法化判据。
            let addr = b.const_int(16, TypeId::PTR);
            let v = b.load_with_flags(addr, ty, flags);
            b.store_with_flags(v, addr, flags);
            b.ret(&[]);
            let mut f = b.finish().unwrap();
            assert!(crate::pipeline::legalize::needs_scalar_legalize(
                &crate::arch::x86::TargetMachine::new(),
                &f
            ));
            assert!(run_pass(&mut f).total() > 0);
            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
            for opcode in [Opcode::Load, Opcode::Store] {
                let accesses: Vec<_> = f.dfg.insts().filter(|(_, i)| i.opcode == opcode).collect();
                assert_eq!(accesses.len(), bits.div_ceil(8) as usize);
                for (_, inst) in accesses {
                    assert_eq!(inst.mem_flags, flags);
                    let v = if opcode == Opcode::Load {
                        inst.results[0]
                    } else {
                        inst.operands[0]
                    };
                    assert_eq!(f.dfg.value_type(v), Some(TypeId::I8));
                }
            }
            assert_eq!(run_pass(&mut f).total(), 0);
        }
    }
}
