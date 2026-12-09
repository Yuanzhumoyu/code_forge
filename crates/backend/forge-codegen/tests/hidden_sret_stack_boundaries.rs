//! Prepared stack-address entry/call checks; production sources remain unchanged.
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetMachine};
use std::sync::Arc;

const CONVENTION: &str = "stack_result";

fn context<M: TargetMachine + 'static>(
    machine: M,
    base: &str,
    options: CompileOptions,
) -> Arc<CompileContext<M>> {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules(base).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    rules.hidden.sret[0].input = forge_abi::SretInput::Stack { align: None };
    registry.insert_rules(rules).unwrap();
    let mut binding = registry
        .binding(machine.isa_info().name(), base)
        .unwrap()
        .clone();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    registry.insert_binding(binding).unwrap();
    Arc::new(CompileContext::new_with_abi(
        Arc::new(machine),
        options,
        Arc::new(registry),
    ))
}

fn module(base: &str, vector: bool) -> forge_ir::Module {
    let mut source = format!(
        r#"
@target = private constant ptr @write
define {base} i64 @noise(i64 %x) {{ entry: %v = xor i64 %x, 85 ret i64 %v }}
define {CONVENTION} void @write(ptr sret([3 x i64]) %out) {{
entry:
    %p1 = getelementptr i64, ptr %out, i64 1
    %p2 = getelementptr i64, ptr %out, i64 2
    store i64 71, ptr %out
    store i64 72, ptr %p1
    store i64 73, ptr %p2
    %ignored = call {base} i64 @noise(i64 77)
    ret void
}}
define {CONVENTION} [3 x i64] @aggregate() {{
entry:
    %out = alloca [3 x i64], align 8
    %p1 = getelementptr i64, ptr %out, i64 1
    %p2 = getelementptr i64, ptr %out, i64 2
    store i64 71, ptr %out
    store i64 72, ptr %p1
    store i64 73, ptr %p2
    %ignored = call {base} i64 @noise(i64 77)
    %value = load [3 x i64], ptr %out
    ret [3 x i64] %value
}}
define {base} i64 @implicit_call() {{
entry:
    %value = call {CONVENTION} [3 x i64] @aggregate()
    %out = alloca [3 x i64], align 8
    store [3 x i64] %value, ptr %out
    %p1 = getelementptr i64, ptr %out, i64 1
    %p2 = getelementptr i64, ptr %out, i64 2
    %a = load i64, ptr %out
    %b = load i64, ptr %p1
    %c = load i64, ptr %p2
    %ca = icmp eq i64 %a, 71
    %cb = icmp eq i64 %b, 72
    %cc = icmp eq i64 %c, 73
    %ab = and i1 %ca, %cb
    %valid = and i1 %ab, %cc
    %result = zext i1 %valid to i64
    ret i64 %result
}}
"#
    );
    for indirect in [false, true] {
        let (name, load, callee) = if indirect {
            ("indirect", "%callee = load ptr, ptr @target", "%callee")
        } else {
            ("direct", "", "@write")
        };
        source.push_str(&format!(
            r#"
define {base} i64 @{name}() {{
entry:
    %buffer = alloca [5 x i64], align 8
    %out = getelementptr i64, ptr %buffer, i64 1
    %p1 = getelementptr i64, ptr %buffer, i64 2
    %p2 = getelementptr i64, ptr %buffer, i64 3
    %guard = getelementptr i64, ptr %buffer, i64 4
    store i64 12345, ptr %buffer
    store i64 12345, ptr %guard
    store i64 54321, ptr %out
    store i64 54321, ptr %p1
    store i64 54321, ptr %p2
    {load}
    call {CONVENTION} void {callee}(ptr sret([3 x i64]) %out)
    %a = load i64, ptr %out
    %b = load i64, ptr %p1
    %c = load i64, ptr %p2
    %before = load i64, ptr %buffer
    %after = load i64, ptr %guard
    %ca = icmp eq i64 %a, 71
    %cb = icmp eq i64 %b, 72
    %cc = icmp eq i64 %c, 73
    %c0 = icmp eq i64 %before, 12345
    %c1 = icmp eq i64 %after, 12345
    %ab = and i1 %ca, %cb
    %abc = and i1 %ab, %cc
    %guards = and i1 %c0, %c1
    %valid = and i1 %abc, %guards
    %result = zext i1 %valid to i64
    ret i64 %result
}}
"#
        ));
    }
    if vector {
        source.push_str(&format!(
            r#"
define {CONVENTION} <8 x float> @vector() {{
entry:
    %ignored = call {base} i64 @noise(i64 77)
    ret <8 x float> zeroinitializer
}}
"#
        ));
    }
    forge_ir_llvm_parser::parse_module(&source).unwrap()
}

fn compile<M: TargetMachine + 'static>(factory: fn() -> M, base: &str) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let compiled = CompileSession::from_context(context(factory(), base, options))
            .compile_module(&module(base, false))
            .unwrap();
        for name in ["write", "aggregate"] {
            let signature = compiled.signature(name).unwrap();
            assert!(matches!(
                signature.original_entry_plan.hidden.sret,
                Some(forge_abi::PointerLoc::Stack {
                    size: 8,
                    align: 8,
                    ..
                })
            ));
            assert!(matches!(
                signature.entry_plan.hidden.sret,
                Some(forge_abi::PointerLoc::Stack { .. })
            ));
            assert_eq!(signature.entry_plan.ret, forge_abi::RetLoc::Void);
        }
        for name in ["write", "aggregate", "direct", "indirect", "implicit_call"] {
            assert!(!compiled.function(name).unwrap().code.is_empty());
        }
    }
}

#[test]
fn stack_addresses_compile_through_entry_call_and_implicit_result_materialization() {
    compile(forge_codegen::x86::TargetMachine::new, "win64");
    compile(forge_codegen::arm64::TargetMachine::new, "aapcs64");
    compile(forge_codegen::riscv64::TargetMachine::new, "lp64d");
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
fn stack_caller(callee: *const u8) -> forge_isa_runtime::ExecutableMemory {
    // Independent x86 oracle for this custom stack-input convention. The inherited
    // Win64 shadow is 32 bytes; SysV has none. Entry alignment includes the return address.
    let (frame, store): (u8, &[u8]) = if cfg!(windows) {
        (56, &[0x48, 0x89, 0x4c, 0x24, 32]) // [call-SP+32] = RCX
    } else {
        (24, &[0x48, 0x89, 0x3c, 0x24]) // [call-SP] = RDI
    };
    let mut code = vec![0x48, 0x83, 0xec, frame];
    code.extend_from_slice(store);
    code.extend_from_slice(&[0x48, 0xb8]);
    code.extend_from_slice(&(callee as usize as u64).to_le_bytes());
    code.extend_from_slice(&[0xff, 0xd0, 0x48, 0x83, 0xc4, frame, 0xc3]);
    forge_isa_runtime::ExecutableMemory::new(&code).unwrap()
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn stack_inputs_execute_direct_indirect_and_implicit_calls_and_echo_across_nested_calls() {
    let base = if cfg!(windows) { "win64" } else { "sysv64" };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut jit = forge_codegen::jit::JitLoader::from_context(context(
            forge_codegen::x86::TargetMachine::new(),
            base,
            options,
        ));
        jit.compile_module(&module(base, false)).unwrap();
        for name in ["direct", "indirect", "implicit_call"] {
            let function = jit.bind::<extern "C" fn() -> u64>(name).unwrap();
            // SAFETY: the outer wrapper has the native scalar signature validated by bind.
            assert_eq!(unsafe { function.call() }, 1, "{name}");
        }
        for name in ["write", "aggregate"] {
            let memory = stack_caller(jit.get_ptr(name).unwrap());
            let mut buffer = [12345u64, 54321, 54321, 54321, 12345];
            let pointer = buffer[1..].as_mut_ptr().cast::<u8>();
            // SAFETY: the oracle transfers the full writable pointer at the declared stack
            // location; both entry forms write three u64 values and echo the pointer in RAX.
            let call =
                unsafe { memory.get_fn::<unsafe extern "C" fn(*mut u8) -> *mut u8>(0) }.unwrap();
            assert_eq!(unsafe { call(pointer) }, pointer, "{name} echo");
            assert_eq!(buffer, [12345, 71, 72, 73, 12345], "{name} bytes/guards");
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn implicit_vector_stack_address_and_echo_survive_a_nested_call() {
    assert!(
        std::is_x86_feature_detected!("avx"),
        "this vector execution regression requires AVX"
    );
    #[repr(align(32))]
    struct Buffer([u8; 96]);
    let base = if cfg!(windows) { "win64" } else { "sysv64" };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut jit = forge_codegen::jit::JitLoader::from_context(context(
            forge_codegen::x86::TargetMachine::new(),
            base,
            options,
        ));
        jit.compile_module(&module(base, true)).unwrap();
        let memory = stack_caller(jit.get_ptr("vector").unwrap());
        let mut buffer = Buffer([0xa5; 96]);
        let pointer = buffer.0[32..].as_mut_ptr();
        // SAFETY: the output starts at a 32-byte aligned, writable 32-byte region;
        // the independent caller follows the custom stack-input and RAX-echo contract.
        let call = unsafe { memory.get_fn::<unsafe extern "C" fn(*mut u8) -> *mut u8>(0) }.unwrap();
        assert_eq!(unsafe { call(pointer) }, pointer);
        assert_eq!(&buffer.0[..32], &[0xa5; 32]);
        assert_eq!(&buffer.0[32..64], &[0; 32]);
        assert_eq!(&buffer.0[64..], &[0xa5; 32]);
    }
}
