#![cfg(feature = "jit")]
//! v32 M2-c2：带输入的聚合输出绑定。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{Module, TypeId};

#[repr(C)]
#[derive(Debug)]
struct Pair {
    a: i64,
    b: i64,
}

#[test]
fn aggregate_out_with_input() {
    x86::ensure_registered();
    let mut module = Module::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "x"), (TypeId::PTR, "out")], &[]);
    let mut b = FunctionBuilder::new("make_pair", TypeContext::new(), sig);
    let (e, p) = b.create_block_with_params(&[(TypeId::I64, "x"), (TypeId::PTR, "out")]);
    b.switch_to_block(e);
    let eleven = b.const_int(11, TypeId::I64);
    let one = b.const_int(1, TypeId::I64);
    let p1 = b.gep(p[1], &[one], TypeId::I64);
    b.store(eleven, p[1]);
    b.store(p[0], p1);
    b.ret(&[]);
    module.add_function(b.finish().expect("make_pair"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind_out_with::<i64, Pair, ()>("make_pair")
        .expect("bind_out_with");
    // SAFETY: make_pair 只写 out 的两个 i64 字段，不读取未初始化内存、不保留指针。
    let (pair, ()) = unsafe { f.call(7) };
    // SAFETY: callee 无条件初始化 Pair 的全部字段，布局与宿主 repr(C) 相同。
    let pair = unsafe { pair.assume_init() };
    assert_eq!((pair.a, pair.b), (11, 7));
    println!("bind_out_with make_pair(x=7)={pair:?}");
}
