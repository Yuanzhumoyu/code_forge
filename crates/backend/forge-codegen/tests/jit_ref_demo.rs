//! v32 M2-a：聚合按引用安全绑定（`bind_ref`/`bind_ref_mut`）。
//! 绑定层只传 ptr，不需要字段布局；JIT 函数读/写宿主 `#[repr(C)]` 结构体。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::types::{FunctionSignature, TypeContext};
use forge_ir::{Module, TypeId};

#[repr(C)]
struct Pair {
    a: i64,
    b: i64,
}

#[test]
fn aggregate_by_ref_safe_calls() {
    x86::ensure_registered();
    let mut module = Module::new();

    let sig_r = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
    let mut rb = FunctionBuilder::new("read_b", TypeContext::new(), sig_r);
    let (re, rp) = rb.create_block_with_params(&[(TypeId::PTR, "p")]);
    rb.switch_to_block(re);
    let one = rb.const_int(1, TypeId::I64);
    let p1 = rb.gep(rp[0], &[one], TypeId::I64);
    let b = rb.load(p1, TypeId::I64);
    rb.ret(&[b]);
    let read = module.add_function(rb.finish().expect("read_b"));

    let sig_w = FunctionSignature::new(&[(TypeId::PTR, "p")], &[]);
    let mut wb = FunctionBuilder::new("write_a", TypeContext::new(), sig_w);
    let (we, wp) = wb.create_block_with_params(&[(TypeId::PTR, "p")]);
    wb.switch_to_block(we);
    let v = wb.const_int(42, TypeId::I64);
    wb.store(v, wp[0]);
    wb.ret(&[]);
    module.add_function(wb.finish().expect("write_a"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let _ = read;

    let read_ref = jit.bind_ref::<Pair, i64>("read_b").expect("bind_ref");
    let mut pair = Pair { a: 1, b: 9 };
    assert_eq!(read_ref.call(&pair), 9);

    let write_ref = jit
        .bind_ref_mut::<Pair, ()>("write_a")
        .expect("bind_ref_mut");
    write_ref.call(&mut pair);
    assert_eq!(pair.a, 42);
    println!("bind_ref read_b=9, bind_ref_mut write_a=42");
}
