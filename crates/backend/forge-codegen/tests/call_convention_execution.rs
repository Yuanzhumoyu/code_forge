//! 两种实际 ABI 之间调用，覆盖栈参数和跨调用活跃值；架构约束仅属于执行夹具。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileOptions, CompileSession, jit::JitLoader, x86};

#[test]
fn actual_call_alignment_tracks_even_odd_and_mixed_saved_sets() {
    use forge_codegen::CompileContext;
    use forge_ir::*;
    use std::sync::Arc;

    // 独立 x86 观察器：读取入口 RSP % 16，不建帧、不访问调用者数据。
    let observer = forge_isa_runtime::ExecutableMemory::new(&[
        0x48, 0x89, 0xe0, // mov rax, rsp
        0x48, 0x83, 0xe0, 0x0f, // and rax, 15
        0xc3, // ret
    ])
    .unwrap();
    let target: unsafe extern "sysv64" fn() -> u64 = unsafe { observer.get_fn(0) }.unwrap();
    // 只增加保存义务，保证 Rust 调用者原有的 SysV 保存集始终得到满足。
    for extra in [vec![], vec!["RDI"], vec!["RDI", "RSI"], vec!["RDI", "XMM8"]] {
        let mut saved = vec!["RBX", "R12", "R13", "R14", "R15"];
        saved.extend(extra);
        for local_bytes in [1, 7, 16, 23] {
            for options in [CompileOptions::off(), CompileOptions::default()] {
                let mut registry = forge_abi::builtin::registry().unwrap();
                let mut binding = registry.binding("x86_64", "sysv64").unwrap().clone();
                binding.pools.insert(
                    "cs_gpr".into(),
                    saved
                        .iter()
                        .map(|r| forge_abi::binding::RegSelector::Name((*r).into()))
                        .collect(),
                );
                registry.insert_binding(binding).unwrap();
                let context = Arc::new(
                    CompileContext::new(Arc::new(x86::TargetMachine::new()), options)
                        .with_abi_registry(Arc::new(registry)),
                );
                let signature = FunctionSignature::new(&[(TypeId::PTR, "target")], &[TypeId::I64])
                    .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
                let mut builder =
                    FunctionBuilder::new("stack_residue", TypeContext::new(), signature);
                let (_, args) = builder.create_entry_block();
                let byte = builder.const_int(17, TypeId::I8);
                let area = builder.stack_addr(-local_bytes);
                builder.store(byte, area);
                let result = builder.call_indirect_with_site(
                    args[0],
                    &[area],
                    &[TypeId::I64],
                    &[],
                    CallSite {
                        convention: Some(CallConvId::builtin(ConvName::SysV64)),
                        ..Default::default()
                    },
                );
                builder.ret(&result);
                let compiled = CompileSession::from_context(context)
                    .compile(&builder.finish().unwrap())
                    .unwrap();
                let memory =
                    forge_isa_runtime::ExecutableMemory::new(&compiled.function.code).unwrap();
                // SAFETY: 被调用函数均为上方保活的机器码；入口按 SysV 接收指针并返回整数。
                let caller: unsafe extern "sysv64" fn(*const u8) -> u64 =
                    unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(
                    unsafe { caller(target as *const u8) },
                    8,
                    "saved={saved:?}, locals={local_bytes}"
                );
            }
        }
    }
}

#[test]
fn explicit_cross_convention_calls_preserve_stack_args_and_live_values() {
    for (caller, callee) in [("win64cc", "sysv64"), ("sysv64", "win64cc")] {
        for options in [CompileOptions::off(), CompileOptions::default()] {
            let source = format!(
                r#"
define {callee} i64 @target(i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %f, i64 %g, i64 %h) {{
entry:
    %x = add i64 %a, %b
    %y = add i64 %c, %d
    %z = add i64 %e, %f
    %w = add i64 %g, %h
    %xy = add i64 %x, %y
    %zw = add i64 %z, %w
    %r = add i64 %xy, %zw
    ret i64 %r
}}
define {caller} i64 @entry(i64 %live) {{
entry:
    %r = call {callee} i64 @target(i64 1, i64 2, i64 3, i64 4, i64 5, i64 6, i64 7, i64 8)
    %sum = add i64 %r, %live
    ret i64 %sum
}}
"#
            );
            let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
            let compiled = CompileSession::new(x86::TargetMachine::new())
                .with_options(options)
                .compile_module(&module)
                .unwrap();
            let mut jit = JitLoader::new(x86::TargetMachine::new());
            jit.install(compiled).unwrap();
            let ptr = jit.get_ptr("entry").unwrap();
            // SAFETY: 每个转换与对应 IR 入口约定及签名完全一致，loader 保活两函数。
            let result = unsafe {
                if caller == "win64cc" {
                    let f: unsafe extern "win64" fn(i64) -> i64 = std::mem::transmute(ptr);
                    f(6)
                } else {
                    let f: unsafe extern "sysv64" fn(i64) -> i64 = std::mem::transmute(ptr);
                    f(6)
                }
            };
            assert_eq!(result, 42, "{caller} -> {callee}");
        }
    }
}

#[test]
fn indirect_variadic_call_uses_its_explicit_fixed_prefix() {
    use forge_ir::*;
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let callee_signature = FunctionSignature::new(&[(TypeId::I32, "fixed")], &[TypeId::F64])
        .with_variadic(true)
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    jit.add_function("varargs", &callee_signature, |b| {
        b.create_entry_block();
        let va = b.va_start();
        let a = b.va_arg(va, TypeId::F64);
        let c = b.va_arg(va, TypeId::F64);
        let sum = b.fadd(a, c);
        b.ret(&[sum]);
    })
    .unwrap();
    let callee = jit.get_ptr("varargs").unwrap();
    let signature = FunctionSignature::new(&[(TypeId::PTR, "target")], &[TypeId::F64])
        .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let mut b = FunctionBuilder::new("indirect", TypeContext::new(), signature.clone());
        let (_, args) = b.create_entry_block();
        let fixed = b.const_int(0, TypeId::I32);
        let a = b.const_float(17.5f64.to_bits(), TypeId::F64);
        let c = b.const_float(24.5f64.to_bits(), TypeId::F64);
        let result = b.call_indirect_with_site(
            args[0],
            &[fixed, a, c],
            &[TypeId::F64],
            &[],
            CallSite {
                convention: Some(CallConvId::builtin(ConvName::Win64)),
                signature: Some(CallSignature {
                    params: vec![TypeId::I32],
                    variadic: true,
                }),
                ..Default::default()
            },
        );
        b.ret(&result);
        let compiled = CompileSession::new(x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = forge_isa_runtime::ExecutableMemory::new(&compiled.function.code).unwrap();
        // SAFETY: 入口是 SysV(ptr)->f64；目标为上面保活的 Win64(i32,...)->f64。
        let f: unsafe extern "sysv64" fn(*const u8) -> f64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { f(callee) }, 42.0);
    }
}
