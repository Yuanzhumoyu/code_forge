#![cfg(windows)]
//! v32：host 直接调用 Win64 变参 callee（整数/浮点）。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_ir::TypeId;
use forge_ir::ir::types::FunctionSignature;

#[test]
fn host_win64_int_varargs() {
    x86::ensure_registered();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64]).with_variadic(true);
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.add_function("vsum3", &sig, |b| {
        let (e, _p) = b.create_block_with_params(&[(TypeId::I64, "n")]);
        b.switch_to_block(e);
        let ap = b.va_start();
        let a = b.va_arg(ap, TypeId::I64);
        let c = b.va_arg(ap, TypeId::I64);
        let d = b.va_arg(ap, TypeId::I64);
        let s1 = b.iadd(a, c);
        let s = b.iadd(s1, d);
        b.ret(&[s]);
    })
    .expect("vsum3");
    let f = unsafe { jit.bind_variadic::<unsafe extern "C" fn(i64, ...) -> i64>("vsum3") }
        .expect("bind_variadic");
    assert_eq!(unsafe { (f.raw())(3i64, 10i64, 20i64, 30i64) }, 60);
}

#[test]
fn host_win64_float_varargs() {
    x86::ensure_registered();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64]).with_variadic(true);
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.add_function("vfsum", &sig, |b| {
        let (e, _p) = b.create_block_with_params(&[(TypeId::I64, "n")]);
        b.switch_to_block(e);
        let ap = b.va_start();
        let a = b.va_arg(ap, TypeId::F64);
        let c = b.va_arg(ap, TypeId::F64);
        let s = b.fadd(a, c);
        let r = b.fptosi(s, TypeId::I64);
        b.ret(&[r]);
    })
    .expect("vfsum");
    let f = unsafe { jit.bind_variadic::<unsafe extern "C" fn(i64, ...) -> i64>("vfsum") }
        .expect("bind_variadic");
    assert_eq!(unsafe { (f.raw())(2i64, 4.5f64, 7.0f64) }, 11);
}
