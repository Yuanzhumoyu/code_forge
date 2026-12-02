#![cfg(feature = "jit")]
#![cfg(windows)]
//! v32 M1b：sysv64 i128 形参的 JIT 内部调用（结果收窄为 i64）。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{CallConvId, ConvName, Module, TypeId};

#[test]
fn i128_sysv_call_narrow_result_runs() {
    x86::ensure_registered();
    let i128 = TypeId::I128;
    let i64 = TypeId::I64;
    let mut jit = JitLoader::new(x86::TargetMachine::new());

    let mut sig = FunctionSignature::new(&[(i128, "a"), (i128, "b")], &[i64]);
    sig.calling_convention = CallConvId::Builtin(ConvName::SysV64);
    let mut c = FunctionBuilder::new("add128_sysv", TypeContext::new(), sig);
    let (ce, cp) = c.create_block_with_params(&[(i128, "a"), (i128, "b")]);
    c.switch_to_block(ce);
    let sum = c.iadd(cp[0], cp[1]);
    let narrowed = c.ireduce(sum, i64);
    c.ret(&[narrowed]);

    let mut module = Module::new();
    let cref = module.add_function(c.finish().expect("callee"));

    let mut sig_m = FunctionSignature::new(&[], &[i64]);
    // 宿主无参、i64 返回：win64 与 sysv64 在这条形状上寄存器相同，
    // 因此 host 可直接调用 sysv main；main 再以 sysv 调 callee。
    sig_m.calling_convention = CallConvId::Builtin(ConvName::SysV64);
    let mut m = FunctionBuilder::new("main", TypeContext::new(), sig_m);
    let (me, _) = m.create_block_with_params(&[]);
    m.switch_to_block(me);
    let sa = m.alloca(i128, 1);
    let sb = m.alloca(i128, 1);
    let two = m.const_int(2, i128);
    let three = m.const_int(3, i128);
    m.store(two, sa);
    m.store(three, sb);
    let a = m.load(sa, i128);
    let b = m.load(sb, i128);
    let got = m.call(cref, &[a, b], &[i64])[0];
    m.ret(&[got]);
    module.add_function(m.finish().expect("main"));

    jit.compile_module(&module).expect("compile module");
    // SAFETY: 本用例显式设置 SysV ABI，main 没有参数并返回 i64。
    let f = unsafe { jit.bind_raw::<extern "C" fn() -> i64>("main") }.expect("bind raw");
    assert_eq!(unsafe { f.call() }, 5, "sysv64 i128 形参调用应收窄返回 5");
    println!("i128_sysv_call_narrow(2,3)=5");
}
