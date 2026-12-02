//! Rust 编译器提供独立 SysV 调用者，连续对象和尾标量可暴露取参步长错误。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;
use forge_isa_runtime::ExecutableMemory;

#[repr(C)]
#[derive(Clone, Copy)]
struct Bytes<const N: usize>([u8; N]);

#[test]
fn abi_inputs_in_spill_scratch_are_preserved_before_body_temporaries() {
    for optimized in [false, true] {
        let sig = FunctionSignature::new(&[(TypeId::F64, "fixed"); 8], &[TypeId::F64])
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("scratch_inputs", TypeContext::new(), sig);
        let (_, values) = b.create_entry_block();
        let mut sum = values[0];
        for value in values.into_iter().skip(1) {
            sum = b.fadd(sum, value);
        }
        b.ret(&[sum]);
        let memory = compile(b, optimized);
        // SAFETY: 独立 Rust 调用者使用相同 SysV 签名；全部八个浮点入口都参与结果。
        // scratch 是函数体实现选择，不能让入口的第五、第六个值消失。
        let call: unsafe extern "sysv64" fn(f64, f64, f64, f64, f64, f64, f64, f64) -> f64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call(1., 2., 4., 8., 16., 32., 64., 128.) }, 255.);
    }
}

#[test]
fn native_sysv_caller_passes_two_stack_objects_then_scalar() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let tc = TypeContext::new();
        let a = tc.array_ty(TypeId::I8, 17);
        let b = tc.array_ty(TypeId::I8, 23);
        let params = [(TypeId::I64, "fixed"); 6];
        let sig = FunctionSignature::new(&params, &[TypeId::I64])
            .with_variadic(true)
            .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
        let mut builder = FunctionBuilder::new("receive_va_objects", tc, sig);
        builder.create_entry_block();
        let ap = builder.va_start();
        let a = builder.va_arg(ap, a);
        let b = builder.va_arg(ap, b);
        let tail = builder.va_arg(ap, TypeId::I64);
        let mut sum = tail;
        for (object, size, scale) in [(a, 17, 10), (b, 23, 100)] {
            for i in 0..size {
                let byte = builder.extract_value(object, i);
                let value = builder.uextend(byte, TypeId::I64);
                let factor = builder.const_int(scale, TypeId::I64);
                let value = builder.imul(value, factor);
                sum = builder.iadd(sum, value);
            }
        }
        builder.ret(&[sum]);
        let f = builder.finish().unwrap();
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&f)
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 无浮点参数；固定签名与该变参调用的 SysV 落点一致。六个 GPR
        // 已占满，两个 MEMORY 聚合及尾整数均由 Rust 调用者按各自对齐放到栈上。
        let call: unsafe extern "sysv64" fn(
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            Bytes<17>,
            Bytes<23>,
            u64,
        ) -> u64 = unsafe { memory.get_fn(0) }.unwrap();
        let result = unsafe { call(0, 1, 2, 3, 4, 5, Bytes([3; 17]), Bytes([5; 23]), 7) };
        assert_eq!(result, 17 * 3 * 10 + 23 * 5 * 100 + 7);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Mixed {
    a: f64,
    b: i64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Floats {
    a: f32,
    b: f32,
    c: f32,
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Packed {
    tag: u8,
    value: i64,
}

fn compile(builder: FunctionBuilder, optimized: bool) -> ExecutableMemory {
    let options = if optimized {
        CompileOptions::speed(forge_opt::OptimizationLevel::O2)
    } else {
        CompileOptions::off()
    };
    let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .with_options(options)
        .compile(&builder.finish().unwrap())
        .unwrap();
    ExecutableMemory::new(&code.function.code).unwrap()
}

#[test]
fn native_variadic_call_reconstructs_mixed_and_sse_objects() {
    for optimized in [false, true] {
        let tc = TypeContext::new();
        let mixed = tc
            .borrow_mut()
            .struct_anon(vec![TypeId::F64, TypeId::I64], false);
        let floats = tc.borrow_mut().struct_anon(vec![TypeId::F32; 3], false);
        let sig = FunctionSignature::new(&[(TypeId::I64, "fixed")], &[TypeId::F64])
            .with_variadic(true)
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("classified_va", tc, sig);
        b.create_entry_block();
        let ap = b.va_start();
        let object = b.va_arg(ap, mixed);
        let a = b.extract_value(object, 0);
        let integer = b.extract_value(object, 1);
        let integer = b.sitofp(integer, TypeId::F64);
        let mut sum = b.fadd(a, integer);
        let object = b.va_arg(ap, floats);
        for index in 0..3 {
            let value = b.extract_value(object, index);
            let value = b.fpext(value, TypeId::F64);
            sum = b.fadd(sum, value);
        }
        let tail_float = b.va_arg(ap, TypeId::F64);
        let tail_int = b.va_arg(ap, TypeId::I64);
        let tail_int = b.sitofp(tail_int, TypeId::F64);
        sum = b.fadd(sum, tail_float);
        sum = b.fadd(sum, tail_int);
        b.ret(&[sum]);
        let memory = compile(b, optimized);
        // SAFETY: 真正的变参调用，LLVM 设置 %al 并按 psABI 打包聚合；代码内存保持存活。
        let call: unsafe extern "sysv64" fn(u64, ...) -> f64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe {
                call(
                    0,
                    Mixed { a: 1.25, b: 23 },
                    Floats {
                        a: 2.5,
                        b: 3.75,
                        c: 4.5,
                    },
                    7.5f64,
                    9i64,
                )
            },
            51.5
        );
    }
}

#[test]
fn exhausted_register_class_keeps_other_cursor_for_tail() {
    for optimized in [false, true] {
        for float_full in [false, true] {
            let tc = TypeContext::new();
            let mixed = tc
                .borrow_mut()
                .struct_anon(vec![TypeId::F64, TypeId::I64], false);
            let mut params = vec![(TypeId::I64, "fixed")];
            if float_full {
                params.extend([(TypeId::F64, "fp"); 8]);
            } else {
                params.extend([(TypeId::I64, "gp"); 5]);
            }
            let sig = FunctionSignature::new(&params, &[TypeId::F64])
                .with_variadic(true)
                .with_calling_convention(CallConvId::named("sysv64"));
            let mut b = FunctionBuilder::new("exhausted_va", tc, sig);
            b.create_entry_block();
            let ap = b.va_start();
            let object = b.va_arg(ap, mixed);
            let a = b.extract_value(object, 0);
            let integer = b.extract_value(object, 1);
            let integer = b.sitofp(integer, TypeId::F64);
            let mut sum = b.fadd(a, integer);
            let tail = if float_full {
                let value = b.va_arg(ap, TypeId::I64);
                b.sitofp(value, TypeId::F64)
            } else {
                b.va_arg(ap, TypeId::F64)
            };
            sum = b.fadd(sum, tail);
            b.ret(&[sum]);
            let memory = compile(b, optimized);
            // SAFETY: 每个分支与 IR 固定前缀相同，混合对象必须整体上栈，尾参数使用空闲类。
            if float_full {
                let call: unsafe extern "sysv64" fn(
                    u64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    ...
                ) -> f64 = unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(
                    unsafe {
                        call(
                            0,
                            1.,
                            2.,
                            3.,
                            4.,
                            5.,
                            6.,
                            7.,
                            8.,
                            Mixed { a: 1.25, b: 23 },
                            9i64,
                        )
                    },
                    33.25
                );
            } else {
                let call: unsafe extern "sysv64" fn(u64, u64, u64, u64, u64, u64, ...) -> f64 =
                    unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(
                    unsafe { call(0, 1, 2, 3, 4, 5, Mixed { a: 1.25, b: 23 }, 9f64) },
                    33.25
                );
            }
        }
    }
}

#[test]
fn packed_memory_object_does_not_consume_register_cursor() {
    for optimized in [false, true] {
        let tc = TypeContext::new();
        let packed = tc
            .borrow_mut()
            .struct_anon(vec![TypeId::I8, TypeId::I64], true);
        let sig = FunctionSignature::new(&[(TypeId::I64, "fixed")], &[TypeId::I64])
            .with_variadic(true)
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("packed_va", tc, sig);
        b.create_entry_block();
        let ap = b.va_start();
        let object = b.va_arg(ap, packed);
        let tag = b.extract_value(object, 0);
        let tag = b.uextend(tag, TypeId::I64);
        let value = b.extract_value(object, 1);
        let tail = b.va_arg(ap, TypeId::I64);
        let sum = b.iadd(tag, value);
        let sum = b.iadd(sum, tail);
        b.ret(&[sum]);
        let memory = compile(b, optimized);
        let call: unsafe extern "sysv64" fn(u64, ...) -> i64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call(0, Packed { tag: 5, value: 123 }, 9i64) }, 137);
    }
}

#[test]
fn insufficient_sse_slots_leave_last_slot_for_following_float() {
    for optimized in [false, true] {
        let tc = TypeContext::new();
        let floats = tc.borrow_mut().struct_anon(vec![TypeId::F32; 3], false);
        let mut params = vec![(TypeId::I64, "fixed")];
        params.extend([(TypeId::F64, "fp"); 7]);
        let sig = FunctionSignature::new(&params, &[TypeId::F64])
            .with_variadic(true)
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("partial_sse_va", tc, sig);
        b.create_entry_block();
        let ap = b.va_start();
        let object = b.va_arg(ap, floats);
        let first = b.extract_value(object, 0);
        let last = b.extract_value(object, 2);
        let sum = b.fadd(first, last);
        let sum = b.fpext(sum, TypeId::F64);
        let tail = b.va_arg(ap, TypeId::F64);
        let sum = b.fadd(sum, tail);
        b.ret(&[sum]);
        let memory = compile(b, optimized);
        // SSE 槽宽 16 字节，但此 12 字节对象需要两个寄存器，不能按 ceil(size/16) 取一槽。
        let call: unsafe extern "sysv64" fn(u64, f64, f64, f64, f64, f64, f64, f64, ...) -> f64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe {
                call(
                    0,
                    1.,
                    2.,
                    3.,
                    4.,
                    5.,
                    6.,
                    7.,
                    Floats {
                        a: 1.25,
                        b: 99.,
                        c: 3.5,
                    },
                    9f64,
                )
            },
            13.75
        );
    }
}

#[test]
fn named_aggregate_initializes_both_cursors_by_register_count() {
    for optimized in [false, true] {
        let tc = TypeContext::new();
        let mixed = tc
            .borrow_mut()
            .struct_anon(vec![TypeId::F64, TypeId::I64], false);
        let floats = tc.borrow_mut().struct_anon(vec![TypeId::F32; 3], false);
        let sig =
            FunctionSignature::new(&[(TypeId::I64, "fixed"), (mixed, "named")], &[TypeId::F64])
                .with_variadic(true)
                .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("named_object_va", tc, sig);
        let (_, args) = b.create_entry_block();
        let base = b.extract_value(args[1], 0);
        let ap = b.va_start();
        let object = b.va_arg(ap, floats);
        let last = b.extract_value(object, 2);
        let last = b.fpext(last, TypeId::F64);
        let tail = b.va_arg(ap, TypeId::I64);
        let tail = b.sitofp(tail, TypeId::F64);
        let sum = b.fadd(base, last);
        let sum = b.fadd(sum, tail);
        b.ret(&[sum]);
        let memory = compile(b, optimized);
        let call: unsafe extern "sysv64" fn(u64, Mixed, ...) -> f64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe {
                call(
                    0,
                    Mixed { a: 1.25, b: 111 },
                    Floats {
                        a: 22.,
                        b: 33.,
                        c: 3.5,
                    },
                    9i64,
                )
            },
            13.75
        );
    }
}

#[unsafe(naked)]
unsafe extern "sysv64" fn invoke_vector_va(_target: *const (), _input: *const i32) -> i64 {
    // 单个 SSE/SSEUP 对象共用 xmm0，al=1；显式汇编独立定义这个变参调用边界。
    core::arch::naked_asm!(
        "sub rsp, 8",
        "mov r11, rdi",
        "xor edi, edi",
        "movups xmm0, [rsi]",
        "mov eax, 1",
        "call r11",
        "add rsp, 8",
        "ret",
    );
}

#[test]
fn sseup_va_arg_reads_all_lanes_from_one_saved_register() {
    for optimized in [false, true] {
        let tc = TypeContext::new();
        let vector = tc.vector_ty(TypeId::I32, 4);
        let object = tc.borrow_mut().struct_anon(vec![vector], false);
        let sig = FunctionSignature::new(&[(TypeId::I64, "fixed")], &[TypeId::I64])
            .with_variadic(true)
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("sseup_va", tc, sig);
        b.create_entry_block();
        let ap = b.va_start();
        let value = b.va_arg(ap, object);
        let vector = b.extract_value(value, 0);
        let mut sum = b.constant(0i64);
        for index in 0..4 {
            let index = b.constant(index);
            let lane = b.vextract(vector, index);
            let lane = b.sextend(lane, TypeId::I64);
            sum = b.iadd(sum, lane);
        }
        b.ret(&[sum]);
        let memory = compile(b, optimized);
        let target: unsafe extern "sysv64" fn(u64, ...) -> i64 =
            unsafe { memory.get_fn(0) }.unwrap();
        let lanes = [11, -23, 37, 49];
        // SAFETY: 桥按上面的真实变参签名传入 16 字节对象，所有 lane 均可访问。
        assert_eq!(
            unsafe { invoke_vector_va(target as *const (), lanes.as_ptr()) },
            74
        );
    }
}
