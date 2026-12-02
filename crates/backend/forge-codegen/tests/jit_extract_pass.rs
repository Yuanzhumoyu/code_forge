#![cfg(feature = "jit")]
#![cfg(windows)]
//! M2：extractvalue 早期改写后，小聚合形参直接取字段。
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
fn extract_small_param_field() {
    x86::ensure_registered();
    let ctx = TypeContext::new();
    let i64_ty = TypeId::I64;
    let small_ty = ctx.borrow_mut().struct_anon(vec![i64_ty], false);
    let sig = FunctionSignature::new(&[(small_ty, "s")], &[i64_ty]);
    let mut b = FunctionBuilder::new("read_small", ctx, sig);
    let (e, p) = b.create_block_with_params(&[(small_ty, "s")]);
    b.switch_to_block(e);
    let v = b.extract_value(p[0], 0);
    b.ret(&[v]);
    let mut module = Module::new();
    module.add_function(b.finish().expect("read_small"));

    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.compile_module(&module).expect("compile module");
    let f = jit
        .bind::<extern "C" fn(Small) -> i64>("read_small")
        .expect("bind");
    // SAFETY: callee 按本用例声明的 Small 布局读取有效整数域。
    let got = unsafe { f.call(Small { v: 33 }) };
    println!("extract_pass={got}");
    assert_eq!(got, 33);
}
