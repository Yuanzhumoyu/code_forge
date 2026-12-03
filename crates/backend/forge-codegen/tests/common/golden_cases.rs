//! 金标字节与行为执行共用同一组函数构造器。
#![allow(dead_code)]
use super::backend::{CompileSession, machine::target::TargetMachine};
use super::ir::{
    CallConvId, FuncRef, Function, FunctionBuilder, FunctionSignature, InstFlags, IntCC, Module,
    TypeContext, TypeId,
};

/// 金标用例（顺序即夹具文件里的顺序）。
pub const CASES: &[&str] = &[
    "ret_i64",
    "add_i64",
    "branch",
    "many_args",
    "direct_call",
    "f64_add",
];

/// 单函数用例（不含跨函数调用）。
/// 约定显式钉死：宿主无关的字节基线不能随“这台机器上的 C 是哪份”漂移。
pub fn build_single(case: &str, conv: CallConvId) -> Function {
    match case {
        "ret_i64" => {
            let sig = FunctionSignature::new(&[], &[TypeId::I64]).with_calling_convention(conv);
            let mut b = FunctionBuilder::new(case, TypeContext::new(), sig);
            b.create_block_here();
            let v = b.const_int(7i64, TypeId::I64);
            b.ret(&[v]);
            b.finish().expect("build ret_i64")
        }
        "add_i64" => {
            let sig =
                FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
                    .with_calling_convention(conv);
            let mut b = FunctionBuilder::new(case, TypeContext::new(), sig);
            let (entry, p) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
            b.switch_to_block(entry);
            let v = b.iadd(p[0], p[1]);
            b.ret(&[v]);
            b.finish().expect("build add_i64")
        }
        "branch" => {
            let sig =
                FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
                    .with_calling_convention(conv);
            let mut b = FunctionBuilder::new(case, TypeContext::new(), sig);
            let (entry, p) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
            b.switch_to_block(entry);
            let cond = b.icmp(IntCC::Slt, p[0], p[1]);
            let then_b = b.create_block();
            let else_b = b.create_block();
            b.branch(cond, then_b, &[], else_b, &[]);
            b.switch_to_block(then_b);
            b.ret(&[p[0]]);
            b.switch_to_block(else_b);
            b.ret(&[p[1]]);
            b.finish().expect("build branch")
        }
        "many_args" => {
            let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
            let params: Vec<(TypeId, &str)> = names.iter().map(|n| (TypeId::I64, *n)).collect();
            let sig = FunctionSignature::new(&params, &[TypeId::I64]).with_calling_convention(conv);
            let mut b = FunctionBuilder::new(case, TypeContext::new(), sig);
            let (entry, p) = b.create_block_with_params(&params);
            b.switch_to_block(entry);
            let mut acc = p[0];
            for v in &p[1..] {
                acc = b.iadd(acc, *v);
            }
            b.ret(&[acc]);
            b.finish().expect("build many_args")
        }
        "f64_add" => {
            let sig =
                FunctionSignature::new(&[(TypeId::F64, "a"), (TypeId::F64, "b")], &[TypeId::F64])
                    .with_calling_convention(conv);
            let mut b = FunctionBuilder::new(case, TypeContext::new(), sig);
            let (entry, p) = b.create_block_with_params(&[(TypeId::F64, "a"), (TypeId::F64, "b")]);
            b.switch_to_block(entry);
            let v = b.fadd_with_flags(p[0], p[1], InstFlags::NONE);
            b.ret(&[v]);
            b.finish().expect("build f64_add")
        }
        other => panic!("未知金标用例：{other}"),
    }
}

/// `callee(i64) -> i64` + `caller() -> i64`：覆盖直接调用的 lowering 与重定位占位字节。
pub fn build_call_module(conv: CallConvId) -> Module {
    let mut m = Module::new();

    let sig_c = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64])
        .with_calling_convention(conv.clone());
    let mut bc = FunctionBuilder::new("callee", TypeContext::new(), sig_c);
    let (blk, p) = bc.create_block_with_params(&[(TypeId::I64, "x")]);
    bc.switch_to_block(blk);
    let one = bc.const_int(1i64, TypeId::I64);
    let sum = bc.iadd(p[0], one);
    bc.ret(&[sum]);
    m.add_function(bc.finish().expect("build callee"));

    let sig_m = FunctionSignature::new(&[], &[TypeId::I64]).with_calling_convention(conv);
    let mut bm = FunctionBuilder::new("caller", TypeContext::new(), sig_m);
    bm.create_block_here();
    let five = bm.const_int(5i64, TypeId::I64);
    let r = bm.call(FuncRef::new(0), &[five], &[TypeId::I64]);
    bm.ret(&[r[0]]);
    m.add_function(bm.finish().expect("build caller"));
    m
}

/// 编译一个用例，返回该用例要进金标的机器码。
pub fn code_for<M: TargetMachine + Clone>(tm: M, case: &str, conv: CallConvId) -> Vec<u8> {
    if case == "direct_call" {
        let m = build_call_module(conv.clone());
        let compiled = CompileSession::for_module(tm, &m)
            .unwrap()
            .compile_module(&m)
            .expect("编译 direct_call 模块");
        return compiled
            .function("caller")
            .expect("模块里应有 caller")
            .code
            .clone();
    }
    let func = build_single(case, conv);
    CompileSession::new(tm)
        .compile(&func)
        .expect("编译金标用例")
        .function
        .code
}
