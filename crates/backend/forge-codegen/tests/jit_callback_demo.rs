#![cfg(feature = "jit")]
//! v32 M3：JIT 函数通过**函数指针参数**回调宿主函数。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{Module, TypeId};

extern "C" fn double(x: i64) -> i64 {
    x * 2
}

#[test]
fn jit_calls_host_callback() {
    x86::ensure_registered();
    let sig = FunctionSignature::new(&[(TypeId::PTR, "cb"), (TypeId::I64, "x")], &[TypeId::I64]);
    let mut b = FunctionBuilder::new("apply", TypeContext::new(), sig);
    let (e, p) = b.create_block_with_params(&[(TypeId::PTR, "cb"), (TypeId::I64, "x")]);
    b.switch_to_block(e);
    let r = b.call_indirect(p[0], &[p[1]], &[TypeId::I64])[0];
    b.ret(&[r]);
    let mut module = Module::new();
    module.add_function(b.finish().expect("apply"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    type Cb = extern "C" fn(i64) -> i64;
    let f = jit
        .bind::<extern "C" fn(Cb, i64) -> i64>("apply")
        .expect("bind");
    // SAFETY: double 是匹配签名的静态函数，callee 只用传入整数调用该函数。
    assert_eq!(unsafe { f.call(double as Cb, 21) }, 42);
    println!("jit_callback(double, 21)=42");
}
