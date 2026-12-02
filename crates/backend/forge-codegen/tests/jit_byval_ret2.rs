#![cfg(feature = "jit")]
#![cfg(windows)]
//! M2：win64 16B 聚合按值返回（sret 前插 + load 聚合 → ret）。
use forge_codegen::jit::{JitLoader, JitValue};
use forge_codegen::x86;
use forge_codegen::{TargetSpec, pipeline::signature::JitType};
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{Module, TypeId};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Pair {
    a: i64,
    b: i64,
}

unsafe impl JitValue for Pair {
    fn jit_type(_t: &TargetSpec) -> JitType {
        JitType::Struct {
            size: 16,
            align: 8,
            packed: false,
            fields: vec![],
        }
    }
}

#[test]
fn byval_pair_return_from_load() {
    x86::ensure_registered();
    let ctx = TypeContext::new();
    let i64_ty = TypeId::I64;
    let pair_ty = ctx.borrow_mut().struct_anon(vec![i64_ty, i64_ty], false);
    let sig = FunctionSignature::new(&[(i64_ty, "x")], &[pair_ty]);
    let mut b = FunctionBuilder::new("make_pair", ctx, sig);
    let (e, p) = b.create_block_with_params(&[(i64_ty, "x")]);
    b.switch_to_block(e);
    let slot = b.alloca(pair_ty, 1);
    let eleven = b.const_int(11, i64_ty);
    let one = b.const_int(1, i64_ty);
    let p1 = b.gep(slot, &[one], i64_ty);
    b.store(eleven, slot);
    b.store(p[0], p1);
    let v = b.load(slot, pair_ty);
    // sret 必须复制 load 时的快照，不能在返回点重读已修改的局部对象。
    let changed = b.const_int(99, i64_ty);
    b.store(changed, slot);
    b.store(changed, p1);
    b.ret(&[v]);
    let mut module = Module::new();
    module.add_function(b.finish().expect("make_pair"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind::<extern "C" fn(i64) -> Pair>("make_pair")
        .expect("bind");
    // SAFETY: callee 初始化 Pair 的两个整数域，布局与此处 repr(C) 相同。
    let got = unsafe { f.call(7) };
    println!("byval_ret={got:?}");
    assert_eq!((got.a, got.b), (11, 7));
}
