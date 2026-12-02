#![cfg(feature = "jit")]
//! 平台 C ABI 的直接 i128 入口与返回真执行。Win64 入口按引用、返回走 XMM0；
//! SysV 使用整数寄存器对。边界统一消费对象片段，不绑定内部拆肢宽度。
use forge_codegen::CompileSession;
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::TypeId;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};

#[test]
fn i128_entry_by_ref_compiles() {
    x86::ensure_registered();
    let i128 = TypeId::I128;
    let i64 = TypeId::I64;
    let sig = FunctionSignature::new(&[(i128, "a"), (i128, "b")], &[i64]);
    let mut b = FunctionBuilder::new("add128", TypeContext::new(), sig);
    let (entry, p) = b.create_block_with_params(&[(i128, "a"), (i128, "b")]);
    b.switch_to_block(entry);
    let s = b.iadd(p[0], p[1]);
    let narrowed = b.ireduce(s, i64);
    b.ret(&[narrowed]);
    let f = b.finish().expect("build");
    let r = CompileSession::new(x86::TargetMachine::new()).compile(&f);
    match r {
        Ok(c) => println!(
            "i128 by-ref entry compiled: code len {}",
            c.function.code.len()
        ),
        Err(e) => panic!("i128 by-ref entry should compile: {e}"),
    }
}

#[test]
fn i128_entry_by_ref_runs() {
    x86::ensure_registered();
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let i128 = TypeId::I128;
    let i64 = TypeId::I64;
    let sig = FunctionSignature::new(&[(i128, "a"), (i128, "b")], &[i64]);
    jit.add_function("add128", &sig, |b| {
        let (entry, p) = b.create_block_with_params(&[(i128, "a"), (i128, "b")]);
        b.switch_to_block(entry);
        let s = b.iadd(p[0], p[1]);
        let narrowed = b.ireduce(s, i64);
        b.ret(&[narrowed]);
    })
    .expect("add128");

    // 绑定请求从平台 C 规则规划完整签名，与编译产物的物理计划核对。
    let f = jit
        .bind::<extern "C" fn(i128, i128) -> i64>("add128")
        .expect("bind add128");
    let (a, b) = (2i128, 3i128);
    // SAFETY: 此用例验证 Win64 i128 的实际传参，callee 只相加并截取低肢。
    let got = unsafe { f.call(a, b) };
    assert_eq!(got, 5, "by-ref i128 形参应读到 2+3 的低 64 位");
    println!("i128_by_ref_add(2,3)={got}");
}

/// 以完整 i128 调用，验证高低半部和跨半部进位；Win64 走 XMM0，SysV 走 GP 对。
#[test]
fn i128_return_preserves_both_halves() {
    x86::ensure_registered();
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let i128 = TypeId::I128;
    let i64 = TypeId::I64;
    let sig = FunctionSignature::new(&[(i64, "a")], &[i128]);
    jit.add_function("widen", &sig, |b| {
        let (entry, p) = b.create_block_with_params(&[(i64, "a")]);
        b.switch_to_block(entry);
        let wide = b.uextend(p[0], i128);
        let addend = b.constant((17i128 << 64) | 5);
        let result = b.iadd(wide, addend);
        b.ret(&[result]);
    })
    .expect("widen");

    let f = jit
        .bind::<extern "C" fn(i64) -> i128>("widen")
        .expect("bind widen");
    // SAFETY: callee 只零扩展整数，本用例验证返回寄存器的完整值。
    let got = unsafe { f.call(-1i64) };
    assert_eq!(got, (18i128 << 64) | 4, "宽返回必须完整回传且保留进位");
}
