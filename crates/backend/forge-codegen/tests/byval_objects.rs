//! byval 描述前端通过地址提供对象；独立本机消费者验证实际交付的是对象值。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileOptions, CompileSession, x86};
use forge_ir::*;
use forge_isa_runtime::ExecutableMemory;

fn options() -> [CompileOptions; 2] {
    [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ]
}

fn signature(args: &[(TypeId, &str)], rets: &[TypeId]) -> FunctionSignature {
    FunctionSignature::new(args, rets).with_calling_convention(CallConvId::named("sysv64"))
}

fn code(function: &Function, options: CompileOptions) -> ExecutableMemory {
    let compiled = CompileSession::new(x86::TargetMachine::new())
        .with_options(options)
        .compile(function)
        .unwrap();
    ExecutableMemory::new(&compiled.function.code).unwrap()
}

extern "sysv64" fn float_observer(value: f64, tail: f64) -> f64 {
    value - tail
}

#[test]
fn byval_float_entry_and_call_match_independent_scalar_abi() {
    for options in options() {
        let mut b = FunctionBuilder::new(
            "float_entry",
            TypeContext::new(),
            signature(
                &[(TypeId::PTR, "object"), (TypeId::F64, "tail")],
                &[TypeId::F64],
            ),
        );
        let (_, params) = b.create_entry_block();
        let value = b.fload(params[0], TypeId::F64);
        let result = b.fsub(value, params[1]);
        b.ret(&[result]);
        let mut function = b.finish().unwrap();
        function.param_attrs = vec![ParamAttributes {
            byval: Some(TypeId::F64),
            ..Default::default()
        }];
        let memory = code(&function, options.clone());
        // SAFETY: byval(f64) 的对象分类与两个 SysV f64 参数一致，入口只读取恢复的对象。
        let entry: unsafe extern "sysv64" fn(f64, f64) -> f64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { entry(-9.5, 2.25) }, -11.75);

        let mut b = FunctionBuilder::new(
            "float_call",
            TypeContext::new(),
            signature(
                &[
                    (TypeId::PTR, "observer"),
                    (TypeId::PTR, "object"),
                    (TypeId::F64, "tail"),
                ],
                &[TypeId::F64],
            ),
        );
        let (_, params) = b.create_entry_block();
        let result = b.call_indirect_with_site(
            params[0],
            &params[1..],
            &[TypeId::F64],
            &[ParamAttributes {
                byval: Some(TypeId::F64),
                ..Default::default()
            }],
            CallSite {
                convention: Some(CallConvId::named("sysv64")),
                ..Default::default()
            },
        );
        b.ret(&result);
        let memory = code(&b.finish().unwrap(), options);
        // SAFETY: 外层是 SysV 两指针加 f64；对象地址有效，目标由独立 Rust 标量函数提供。
        let invoke: unsafe extern "sysv64" fn(*const (), *const f64, f64) -> f64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { invoke(float_observer as *const (), &-9.5, 2.25) },
            -11.75
        );
    }
}

#[unsafe(naked)]
unsafe extern "sysv64" fn vector_observer() -> u64 {
    // 直接观察 XMM0 的两个 64 位片段，避免只验证低 lane。
    core::arch::naked_asm!(
        "movq rax, xmm0",
        "psrldq xmm0, 8",
        "movq rcx, xmm0",
        "xor rax, rcx",
        "ret"
    );
}

#[unsafe(naked)]
unsafe extern "sysv64" fn vector_entry_bridge(
    _input: *const u8,
    _output: *mut u8,
    _entry: *const (),
) {
    // 按 SysV 独立建立 XMM0 + RDI 参数；调用时栈按 16 字节对齐。
    core::arch::naked_asm!(
        "movups xmm0, [rdi]",
        "mov rdi, rsi",
        "sub rsp, 8",
        "call rdx",
        "add rsp, 8",
        "ret"
    );
}

#[test]
fn byval_vector_preserves_every_byte_in_entry_and_call() {
    let input: [u8; 16] = std::array::from_fn(|i| (i * 7 + 3) as u8);
    let expected = u64::from_le_bytes(input[..8].try_into().unwrap())
        ^ u64::from_le_bytes(input[8..].try_into().unwrap());
    for options in options() {
        let types = TypeContext::new();
        let vector = types.vector_ty(TypeId::I8, 16);
        let mut b = FunctionBuilder::new(
            "vector_entry",
            types.clone(),
            signature(&[(TypeId::PTR, "object"), (TypeId::PTR, "output")], &[]),
        );
        let (_, params) = b.create_entry_block();
        let value = b.load(params[0], vector);
        b.store(value, params[1]);
        b.ret(&[]);
        let mut function = b.finish().unwrap();
        function.param_attrs = vec![ParamAttributes {
            byval: Some(vector),
            ..Default::default()
        }];
        let memory = code(&function, options.clone());
        let entry: unsafe extern "sysv64" fn() = unsafe { memory.get_fn(0) }.unwrap();
        let mut output = [0u8; 16];
        // SAFETY: 桥独立交付完整向量及有效输出地址，代码和两块 16 字节内存保持存活。
        unsafe { vector_entry_bridge(input.as_ptr(), output.as_mut_ptr(), entry as *const ()) };
        assert_eq!(output, input);

        let mut b = FunctionBuilder::new(
            "vector_call",
            types,
            signature(
                &[(TypeId::PTR, "observer"), (TypeId::PTR, "object")],
                &[TypeId::I64],
            ),
        );
        let (_, params) = b.create_entry_block();
        let result = b.call_indirect_with_site(
            params[0],
            &params[1..],
            &[TypeId::I64],
            &[ParamAttributes {
                byval: Some(vector),
                ..Default::default()
            }],
            CallSite {
                convention: Some(CallConvId::named("sysv64")),
                ..Default::default()
            },
        );
        b.ret(&result);
        let memory = code(&b.finish().unwrap(), options);
        // SAFETY: 外层是 SysV 两指针，输入 16 字节有效，独立叶汇编只读取 XMM0。
        let invoke: unsafe extern "sysv64" fn(*const (), *const u8) -> u64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { invoke(vector_observer as *const (), input.as_ptr()) },
            expected
        );
    }
}
