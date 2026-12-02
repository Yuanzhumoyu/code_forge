//! Rust/LLVM 的 repr(C) SysV 调用者与被调方分别验证 Forge 的收参、传参和返回。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_isa_runtime::ExecutableMemory;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pair {
    a: f32,
    b: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Triple {
    a: f32,
    b: f32,
    c: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mixed {
    a: f64,
    b: i64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Reversed {
    b: i64,
    a: f64,
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Packed {
    tag: u8,
    value: f64,
}

extern "sysv64" fn pair(value: Pair, tail: f32, integer: i64) -> Pair {
    Pair {
        a: value.a + tail,
        b: value.b + integer as f32,
    }
}
extern "sysv64" fn pair_bits(value: Pair, _: f32, _: i64) -> Pair {
    Pair {
        a: f32::from_bits(value.a.to_bits() ^ 0x1234),
        b: value.b,
    }
}

#[test]
fn packed_float_bits_are_moved_without_numeric_conversion() {
    for optimize in [false, true] {
        let memory = forwarding(
            vec![TypeId::F32; 2],
            false,
            TypeId::F32,
            pair_bits as *const () as usize,
            optimize,
        );
        let f: unsafe extern "sysv64" fn(Pair, f32, i64) -> Pair =
            unsafe { memory.get_fn(0) }.unwrap();
        // 高低两个 f32 合起来也是 NaN 的 f64 位模式；算术转换会损坏 payload。
        let result = unsafe {
            f(
                Pair {
                    a: f32::from_bits(0x7f800123),
                    b: f32::from_bits(0x7ff00001),
                },
                0.,
                0,
            )
        };
        assert_eq!(result.a.to_bits(), 0x7f800123 ^ 0x1234);
        assert_eq!(result.b.to_bits(), 0x7ff00001);
    }
}
extern "sysv64" fn triple(value: Triple, tail: f32, integer: i64) -> Triple {
    Triple {
        a: value.a + tail,
        b: value.b,
        c: value.c + integer as f32,
    }
}
extern "sysv64" fn mixed(value: Mixed, tail: f64, integer: i64) -> Mixed {
    Mixed {
        a: value.a + tail,
        b: value.b + integer,
    }
}
extern "sysv64" fn packed(value: Packed, tail: f64, integer: i64) -> Packed {
    Packed {
        tag: value.tag + integer as u8,
        value: value.value + tail,
    }
}

fn compile(b: FunctionBuilder, optimize: bool) -> ExecutableMemory {
    let options = if optimize {
        CompileOptions::speed(forge_opt::OptimizationLevel::O2)
    } else {
        CompileOptions::off()
    };
    let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .with_options(options)
        .compile(&b.finish().unwrap())
        .unwrap();
    ExecutableMemory::new(&code.function.code).unwrap()
}

fn forwarding(
    fields: Vec<TypeId>,
    packed: bool,
    float: TypeId,
    target: usize,
    optimize: bool,
) -> ExecutableMemory {
    let types = TypeContext::new();
    let object = types.borrow_mut().struct_anon(fields, packed);
    let signature = FunctionSignature::new(
        &[(object, "value"), (float, "tail"), (TypeId::I64, "integer")],
        &[object],
    )
    .with_calling_convention(CallConvId::named("sysv64"));
    let mut b = FunctionBuilder::new("forward", types, signature);
    let (_, args) = b.create_entry_block();
    let address = b.constant(target as u64);
    let address = b.inttoptr(address, TypeId::PTR);
    let result = b.call_indirect(address, &args, &[object])[0];
    b.ret(&[result]);
    compile(b, optimize)
}

#[test]
fn independent_compiler_checks_aggregate_arguments_and_results() {
    for optimize in [false, true] {
        let memory = forwarding(
            vec![TypeId::F32; 2],
            false,
            TypeId::F32,
            pair as *const () as usize,
            optimize,
        );
        // SAFETY: repr(C) fields and SysV convention exactly match the generated signature.
        let f: unsafe extern "sysv64" fn(Pair, f32, i64) -> Pair =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { f(Pair { a: 1.25, b: 2.5 }, 7.0, 9) },
            Pair { a: 8.25, b: 11.5 }
        );

        let memory = forwarding(
            vec![TypeId::F32; 3],
            false,
            TypeId::F32,
            triple as *const () as usize,
            optimize,
        );
        let f: unsafe extern "sysv64" fn(Triple, f32, i64) -> Triple =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe {
                f(
                    Triple {
                        a: 1.25,
                        b: 2.5,
                        c: 3.75,
                    },
                    7.0,
                    9,
                )
            },
            Triple {
                a: 8.25,
                b: 2.5,
                c: 12.75
            }
        );

        let memory = forwarding(
            vec![TypeId::F64, TypeId::I64],
            false,
            TypeId::F64,
            mixed as *const () as usize,
            optimize,
        );
        let f: unsafe extern "sysv64" fn(Mixed, f64, i64) -> Mixed =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { f(Mixed { a: 1.25, b: 23 }, 7.0, 9) },
            Mixed { a: 8.25, b: 32 }
        );

        let memory = forwarding(
            vec![TypeId::I8, TypeId::F64],
            true,
            TypeId::F64,
            packed as *const () as usize,
            optimize,
        );
        let f: unsafe extern "sysv64" fn(Packed, f64, i64) -> Packed =
            unsafe { memory.get_fn(0) }.unwrap();
        let result = unsafe {
            f(
                Packed {
                    tag: 5,
                    value: 1.25,
                },
                7.0,
                9,
            )
        };
        assert_eq!(result.tag, 14);
        assert_eq!({ result.value }, 8.25);
    }
}

extern "sysv64" fn gp_full(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    value: Mixed,
    tail: f64,
) -> f64 {
    value.a + value.b as f64 + tail
}
extern "sysv64" fn fp_full(
    _: f64,
    _: f64,
    _: f64,
    _: f64,
    _: f64,
    _: f64,
    _: f64,
    _: f64,
    value: Reversed,
    tail: i64,
) -> i64 {
    value.a as i64 + value.b + tail
}

#[test]
fn exhausted_pool_preserves_other_class_for_next_argument() {
    for optimize in [false, true] {
        for floats in [false, true] {
            let types = TypeContext::new();
            let fields = if floats {
                vec![TypeId::I64, TypeId::F64]
            } else {
                vec![TypeId::F64, TypeId::I64]
            };
            let object = types.borrow_mut().struct_anon(fields, false);
            let (head, tail, count, target) = if floats {
                (TypeId::F64, TypeId::I64, 8, fp_full as *const () as usize)
            } else {
                (TypeId::I64, TypeId::F64, 6, gp_full as *const () as usize)
            };
            let mut params = vec![(head, "head"); count];
            params.extend([(object, "obj"), (tail, "tail")]);
            let signature = FunctionSignature::new(&params, &[tail])
                .with_calling_convention(CallConvId::named("sysv64"));
            let mut b = FunctionBuilder::new("rollback", types, signature);
            let (_, args) = b.create_entry_block();
            let address = b.constant(target as u64);
            let address = b.inttoptr(address, TypeId::PTR);
            let result = b.call_indirect(address, &args, &[tail])[0];
            b.ret(&[result]);
            let memory = compile(b, optimize);
            // SAFETY: 每个分支的原生签名与 IR 相同，聚合必须整体上栈，tail 使用回滚的槽。
            if floats {
                let f: unsafe extern "sysv64" fn(
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    Reversed,
                    i64,
                ) -> i64 = unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(
                    unsafe { f(1., 2., 3., 4., 5., 6., 7., 8., Reversed { b: 23, a: 7. }, 9) },
                    39
                );
            } else {
                let f: unsafe extern "sysv64" fn(i64, i64, i64, i64, i64, i64, Mixed, f64) -> f64 =
                    unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(
                    unsafe { f(1, 2, 3, 4, 5, 6, Mixed { a: 1.25, b: 23 }, 9.) },
                    33.25
                );
            }
        }
    }
}

#[unsafe(naked)]
unsafe extern "sysv64" fn double_vector() {
    // 独立机器码定义 SSE/SSEUP 共用一个 XMM；四个 lane 都必须跨边界保留。
    core::arch::naked_asm!("paddd xmm0, xmm0", "ret");
}

#[test]
fn sseup_keeps_all_vector_lanes_in_one_register() {
    for optimize in [false, true] {
        let types = TypeContext::new();
        let vector = types.vector_ty(TypeId::I32, 4);
        let object = types.borrow_mut().struct_anon(vec![vector], false);
        let signature = FunctionSignature::new(&[(TypeId::PTR, "in"), (TypeId::PTR, "out")], &[])
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut b = FunctionBuilder::new("vector_bridge", types, signature);
        let (_, args) = b.create_entry_block();
        let value = b.load(args[0], object);
        let target = b.constant(double_vector as *const () as usize as u64);
        let target = b.inttoptr(target, TypeId::PTR);
        let value = b.call_indirect(target, &[value], &[object])[0];
        b.store(value, args[1]);
        b.ret(&[]);
        let memory = compile(b, optimize);
        let f: unsafe extern "sysv64" fn(*const i32, *mut i32) =
            unsafe { memory.get_fn(0) }.unwrap();
        let input = [11, -23, 37, 49];
        let mut output = [0; 4];
        // SAFETY: 两个数组均提供完整 16 字节对象，IR 的加载/存储不要求额外对齐。
        unsafe { f(input.as_ptr(), output.as_mut_ptr()) };
        assert_eq!(output, [22, -46, 74, 98]);
    }
}
