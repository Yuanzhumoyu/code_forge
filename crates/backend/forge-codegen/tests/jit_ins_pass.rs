#![cfg(feature = "jit")]
#![cfg(windows)]
//! M2：insertvalue 早期改写后，win64 16B 聚合按值返回。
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
fn byval_pair_return_insertvalue() {
    x86::ensure_registered();
    let ctx = TypeContext::new();
    let i64_ty = TypeId::I64;
    let pair_ty = ctx.borrow_mut().struct_anon(vec![i64_ty, i64_ty], false);
    let sig = FunctionSignature::new(&[(i64_ty, "x")], &[pair_ty]);
    let mut b = FunctionBuilder::new("make_pair", ctx, sig);
    let (e, p) = b.create_block_with_params(&[(i64_ty, "x")]);
    b.switch_to_block(e);
    let undef = b.undef(pair_ty);
    let eleven = b.const_int(11, i64_ty);
    let t1 = b.insert_value(undef, eleven, 0);
    let t2 = b.insert_value(t1, p[0], 1);
    b.ret(&[t2]);
    let mut module = Module::new();
    module.add_function(b.finish().expect("make_pair"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind::<extern "C" fn(i64) -> Pair>("make_pair")
        .expect("bind");
    // SAFETY: callee 初始化返回聚合的全部字段，与宿主布局一致。
    let got = unsafe { f.call(7) };
    println!("ins_pass={got:?}");
    assert_eq!((got.a, got.b), (11, 7));
}
