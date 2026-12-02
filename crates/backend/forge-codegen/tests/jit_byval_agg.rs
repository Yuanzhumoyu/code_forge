#![cfg(feature = "jit")]
#![cfg(windows)]
//! v32 M2-b 探针：win64 上 >8B 的 `#[repr(C)]` 聚合按值传入（机器 ABI 按引用）。
use forge_codegen::jit::{JitLoader, JitValue};
use forge_codegen::x86;
use forge_codegen::{TargetSpec, pipeline::signature::JitType};
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{Module, TypeId};

#[repr(C)]
#[derive(Clone, Copy)]
struct Pair {
    a: i64,
    b: i64,
}

unsafe impl JitValue for Pair {
    fn jit_type(_target: &TargetSpec) -> JitType {
        JitType::Struct {
            size: 16,
            align: 8,
            packed: false,
            fields: vec![],
        }
    }
}

#[test]
fn by_value_large_aggregate_win64() {
    x86::ensure_registered();
    let ctx = TypeContext::new();
    let i64_ty = TypeId::I64;
    let pair_ty = ctx.borrow_mut().struct_anon(vec![i64_ty, i64_ty], false);
    let sig = FunctionSignature::new(&[(pair_ty, "p")], &[i64_ty]);
    let mut b = FunctionBuilder::new("sum_pair", ctx, sig);
    let (e, p) = b.create_block_with_params(&[(pair_ty, "p")]);
    b.switch_to_block(e);
    let a = b.extract_value(p[0], 0);
    let c = b.extract_value(p[0], 1);
    let s = b.iadd(a, c);
    b.ret(&[s]);
    let mut module = Module::new();
    module.add_function(b.finish().expect("sum_pair"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind::<extern "C" fn(Pair) -> i64>("sum_pair")
        .expect("bind");
    // SAFETY: Pair 的 repr(C) 布局与本用例 IR 对应，callee 只读取两个整数相加。
    assert_eq!(unsafe { f.call(Pair { a: 1, b: 9 }) }, 10);
    println!("by_value_large_aggregate(Pair{{1,9}})=10");
}
