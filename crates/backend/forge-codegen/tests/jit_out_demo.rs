//! 输出缓冲区适配：仅在 callee 确认初始化所有字段后构造 Pair。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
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
fn aggregate_out_call() {
    x86::ensure_registered();
    let mut module = Module::new();
    let sig = FunctionSignature::new(&[(TypeId::PTR, "out")], &[]);
    let mut b = FunctionBuilder::new("make_pair", TypeContext::new(), sig);
    let (e, p) = b.create_block_with_params(&[(TypeId::PTR, "out")]);
    b.switch_to_block(e);
    let a = b.const_int(11, TypeId::I64);
    let c = b.const_int(7, TypeId::I64);
    let one = b.const_int(1, TypeId::I64);
    let p1 = b.gep(p[0], &[one], TypeId::I64);
    b.store(a, p[0]);
    b.store(c, p1);
    b.ret(&[]);
    module.add_function(b.finish().expect("make_pair"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit.bind_out::<Pair, ()>("make_pair").expect("bind_out");
    // SAFETY: make_pair 只写 out 的两个 i64 字段，不读取未初始化内存、不保留指针。
    let (pair, ()) = unsafe { f.call() };
    // SAFETY: 上面的 IR 无条件初始化 Pair 的 a/b，均为有效 i64。
    let pair = unsafe { pair.assume_init() };
    assert_eq!((pair.a, pair.b), (11, 7));
    println!("bind_out make_pair={pair:?}");
}
