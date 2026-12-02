#![cfg(feature = "jit")]
//! 调用点未显式指定另一约定时沿用 caller，必须与被调声明一致。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{CallConvId, ConvName, Module, TypeId};

#[test]
fn cross_conv_call_rejected() {
    x86::ensure_registered();
    let i128 = TypeId::I128;
    let i64 = TypeId::I64;
    let mut jit = JitLoader::new(x86::TargetMachine::new());

    let mut sig = FunctionSignature::new(&[(i128, "a"), (i128, "b")], &[i128]);
    sig.calling_convention = CallConvId::Builtin(ConvName::SysV64);
    let mut c = FunctionBuilder::new("callee", TypeContext::new(), sig);
    let (ce, cp) = c.create_block_with_params(&[(i128, "a"), (i128, "b")]);
    c.switch_to_block(ce);
    let sum = c.iadd(cp[0], cp[1]);
    c.ret(&[sum]);

    let mut module = Module::new();
    let cref = module.add_function(c.finish().expect("callee"));

    // 两端约定显式不同，不依赖测试宿主的 C 别名绑定。
    let sig_m = FunctionSignature::new(&[], &[i64])
        .with_calling_convention(CallConvId::Builtin(ConvName::Win64));
    let mut m = FunctionBuilder::new("main", TypeContext::new(), sig_m);
    let (me, _) = m.create_block_with_params(&[]);
    m.switch_to_block(me);
    let a = m.const_int(2, i128);
    let b = m.const_int(3, i128);
    let got = m.call(cref, &[a, b], &[i128])[0];
    let narrowed = m.ireduce(got, i64);
    m.ret(&[narrowed]);
    module.add_function(m.finish().expect("main"));

    let err = jit
        .compile_module(&module)
        .expect_err("跨约定调用必须 fail-closed");
    let msg = format!("{err}");
    assert!(
        msg.contains("calling convention differs"),
        "应明确拒绝跨约定直接调用：{msg}"
    );
    println!("cross conv call rejected: {msg}");
}
