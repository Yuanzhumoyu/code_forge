#![cfg(all(feature = "jit", windows, target_arch = "x86_64"))]
//! v32：host 直接调用 Win64 变参 callee（整数/浮点）。
use forge_codegen::jit::JitLoader;
use forge_codegen::x86;
use forge_codegen::{CompileContext, CompileOptions};
use forge_ir::TypeId;
use forge_ir::ir::types::FunctionSignature;
use forge_ir::{FunctionBuilder, Module, TypeContext};
use std::sync::Arc;

fn loader(options: CompileOptions) -> JitLoader<x86::TargetMachine> {
    JitLoader::from_context(Arc::new(CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        options,
    )))
}

// 独立消费者按 Windows 的 char* va_list 读取连续槽，不调用 Forge 的取参展开。
unsafe extern "C" fn consume_list(cursor: *const u8) -> i64 {
    // SAFETY: 测试传入六个八字节槽，home 区与调用方栈实参连续且存活到返回。
    unsafe {
        cursor.cast::<i64>().read_unaligned()
            + cursor.add(8).cast::<f64>().read_unaligned() as i64
            + cursor.add(16).cast::<i64>().read_unaligned()
            + cursor.add(24).cast::<f64>().read_unaligned() as i64
            + cursor.add(32).cast::<i64>().read_unaligned()
            + cursor.add(40).cast::<f64>().read_unaligned() as i64
    }
}

fn mixed_receiver(b: &mut FunctionBuilder, external_list: bool) {
    b.create_entry_block();
    let ap = b.va_start();
    let result = if external_list {
        let target = b.const_int(consume_list as *const () as usize as i64, TypeId::I64);
        let target = b.inttoptr(target, TypeId::PTR);
        let cursor = b.load(ap, TypeId::PTR);
        b.call_indirect(target, &[cursor], &[TypeId::I64])[0]
    } else {
        let mut sum = b.constant(0i64);
        for ty in [
            TypeId::I64,
            TypeId::F64,
            TypeId::I64,
            TypeId::F64,
            TypeId::I64,
            TypeId::F64,
        ] {
            let value = b.va_arg(ap, ty);
            let value = if ty == TypeId::F64 {
                b.fptosi(value, TypeId::I64)
            } else {
                value
            };
            sum = b.iadd(sum, value);
        }
        sum
    };
    b.ret(&[result]);
}

#[test]
fn mixed_varargs_cross_home_boundary_and_export_native_va_list() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for external_list in [false, true] {
            let sig = FunctionSignature::new(&[(TypeId::I64, "fixed")], &[TypeId::I64])
                .with_variadic(true);
            let mut jit = loader(options.clone());
            jit.add_function("mixed", &sig, |b| mixed_receiver(b, external_list))
                .unwrap();
            let f = jit
                .bind_variadic::<unsafe extern "C" fn(i64, ...) -> i64>("mixed")
                .unwrap();
            // SAFETY: 实参数量及提升后的类型与两种消费者完全一致；代码与栈均存活。
            assert_eq!(
                unsafe { (f.raw())(0, 10i64, 2.5f64, 30i64, 4.5f64, 50i64, 6.5f64) },
                102
            );

            let mut module = Module::new();
            let mut b = FunctionBuilder::new("mixed", TypeContext::new(), sig);
            mixed_receiver(&mut b, external_list);
            let callee = module.add_function(b.finish().unwrap());
            let mut b = FunctionBuilder::new(
                "caller",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I64]),
            );
            b.create_entry_block();
            let args = [
                b.constant(0i64),
                b.constant(10i64),
                b.constant(2.5f64),
                b.constant(30i64),
                b.constant(4.5f64),
                b.constant(50i64),
                b.constant(6.5f64),
            ];
            let result = b.call(callee, &args, &[TypeId::I64])[0];
            b.ret(&[result]);
            module.add_function(b.finish().unwrap());
            let mut jit = loader(options.clone());
            jit.compile_module(&module).unwrap();
            let f = jit.bind::<extern "C" fn() -> i64>("caller").unwrap();
            // SAFETY: 无外部输入，唯一原生调用读取上面精确构造的六槽序列。
            assert_eq!(unsafe { f.call() }, 102);
        }
    }
}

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
    let f = jit
        .bind_variadic::<unsafe extern "C" fn(i64, ...) -> i64>("vsum3")
        .expect("bind_variadic");
    // SAFETY: Win64 callee 读取三个 i64 实参，数量/类型与传入一致；loader 仍存活。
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
    let f = jit
        .bind_variadic::<unsafe extern "C" fn(i64, ...) -> i64>("vfsum")
        .expect("bind_variadic");
    // SAFETY: Win64 callee 读取两个已提升的 f64 实参，不读取其余参数。
    assert_eq!(unsafe { (f.raw())(2i64, 4.5f64, 7.0f64) }, 11);
}
