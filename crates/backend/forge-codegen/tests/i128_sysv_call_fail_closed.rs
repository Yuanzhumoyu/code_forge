//! v32 M1b：sysv64 i128 的 JIT 内部调用**尚未打通**——call 实参仍按宽聚合物化，
//! 缺少“把 i128 实参拆成两个 i64 传入”的调用侧路径。本测试钉住 fail-closed。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{CallConvId, ConvName, Module, TypeId};

#[test]
fn i128_sysv_call_fail_closed() {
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

    // main 用默认 C（win64）调用 sysv callee；宿主只以 win64 调 main。
    let sig_m = FunctionSignature::new(&[], &[i64]);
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
        .expect_err("sysv i128 调用侧尚未实现，应 fail-closed");
    let msg = format!("{err}");
    assert!(
        msg.contains("AGG_ARG_INSERTVALUE_CHAIN"),
        "应明确指向调用实参拆段缺口：{msg}"
    );
    println!("sysv i128 call fail-closed: {msg}");
}
