#![cfg(feature = "jit")]
#![cfg(windows)]
//! M2：win64 ≤8B 小聚合按值返回（整数返回寄存器）。
use forge_codegen::jit::{JitLoader, JitValue};
use forge_codegen::x86;
use forge_codegen::{TargetSpec, pipeline::signature::JitType};
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{Module, TypeId};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Small {
    v: i64,
}

unsafe impl JitValue for Small {
    fn jit_type(_t: &TargetSpec) -> JitType {
        JitType::Struct {
            size: 8,
            align: 8,
            packed: false,
            fields: vec![],
        }
    }
}

#[test]
fn byval_small_return() {
    x86::ensure_registered();
    let ctx = TypeContext::new();
    let i64_ty = TypeId::I64;
    let small_ty = ctx.borrow_mut().struct_anon(vec![i64_ty], false);
    let sig = FunctionSignature::new(&[], &[small_ty]);
    let mut b = FunctionBuilder::new("make_small", ctx, sig);
    let (e, _p) = b.create_block_with_params(&[]);
    b.switch_to_block(e);
    let slot = b.alloca(small_ty, 1);
    let v = b.const_int(33, i64_ty);
    b.store(v, slot);
    let out = b.load(slot, small_ty);
    // load 已取得值；之后覆写来源不能改变返回的小聚合。
    let changed = b.const_int(99, i64_ty);
    b.store(changed, slot);
    b.ret(&[out]);
    let mut module = Module::new();
    module.add_function(b.finish().expect("make_small"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind::<extern "C" fn() -> Small>("make_small")
        .expect("bind");
    // SAFETY: callee 初始化 Small 的唯一整数域，与宿主 repr(C) 布局一致。
    let got = unsafe { f.call() };
    println!("small_ret={got:?}");
    assert_eq!(got.v, 33);
}
