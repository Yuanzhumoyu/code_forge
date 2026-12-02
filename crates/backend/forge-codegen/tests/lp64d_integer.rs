//! 目标规则的规划／编码和读取算法的本机执行分别验证，外部架构机器码不在此执行。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;

#[test]
fn riscv_wide_parameter_return_and_split_aggregate_compile() {
    for prefix in [0, 7, 9] {
        for aggregate in [false, true] {
            let types = TypeContext::new();
            let ty = if aggregate {
                types.borrow_mut().struct_anon(vec![TypeId::I64; 2], false)
            } else {
                TypeId::I128
            };
            let mut params = vec![(TypeId::I64, "p"); prefix];
            params.push((ty, "value"));
            let signature = FunctionSignature::new(&params, &[ty])
                .with_calling_convention(CallConvId::named("lp64d"));
            let mut builder = FunctionBuilder::new("identity", types, signature);
            let (_, args) = builder.create_entry_block();
            builder.ret(&[args[prefix]]);
            let function = builder.finish().unwrap();
            for options in [
                CompileOptions::off(),
                CompileOptions::speed(forge_opt::OptimizationLevel::O2),
            ] {
                let code = CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                    .with_options(options)
                    .compile(&function)
                    .unwrap();
                assert!(!code.function.code.is_empty());
            }
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn linear_variadic_reader_aligns_wide_scalar_and_preserves_tail() {
    use std::sync::Arc;
    #[repr(C, align(32))]
    struct Buffer([u64; 8]);
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut registry = forge_abi::builtin::registry().unwrap();
        let mut rules = registry.rules("sysv64").unwrap().clone();
        let mut shape = forge_abi::rules::preset_va_shape("riscv_save_area")
            .unwrap()
            .clone();
        // 本测试从显式指针读取手工区，不需要序言保存区；只是复用线性读取协议。
        // 函数的命名参数仍遵守真正的 SysV64，因此可用独立 Rust 调用者核验结果。
        shape.save = None;
        shape.int_arg.step = Some(8);
        rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
        registry.insert_rules(rules).unwrap();
        let types = TypeContext::new();
        types
            .borrow_mut()
            .data_layout
            .integer_alignments
            .insert(128, 16);
        let signature = FunctionSignature::new(&[(TypeId::PTR, "ap")], &[TypeId::I64])
            .with_calling_convention(CallConvId::named("sysv64"))
            .with_variadic(true);
        let mut b = FunctionBuilder::new("read_wide", types, signature);
        let (_, args) = b.create_entry_block();
        let wide = b.va_arg(args[0], TypeId::I128);
        let low = b.ireduce(wide, TypeId::I64);
        let shift = b.const_int(64, TypeId::I128);
        let high = b.ushr(wide, shift);
        let high = b.ireduce(high, TypeId::I64);
        let tail = b.va_arg(args[0], TypeId::I64);
        let sum = b.iadd(low, high);
        let sum = b.iadd(sum, tail);
        b.ret(&[sum]);
        let context = Arc::new(
            forge_codegen::CompileContext::new(
                Arc::new(forge_codegen::x86::TargetMachine::new()),
                options,
            )
            .with_abi_registry(Arc::new(registry)),
        );
        let code = CompileSession::from_context(context)
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
        let buffer = Buffer([0xcccc, 0xdddd, 33, 77, 27, 0xeeee, 0, 0]);
        let mut cursor = buffer.0.as_ptr().wrapping_add(1) as usize;
        // SAFETY: 一个 SysV 指针参数，函数只读取仍存活的 buffer 并更新 cursor。
        // 编译器提供真正调用边界；手工游标刻意位于填充区，结果必须来自对齐后的对象。
        let call: unsafe extern "sysv64" fn(*mut usize) -> u64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call(&mut cursor) }, 137);
        assert_eq!(cursor, buffer.0.as_ptr().wrapping_add(5) as usize);
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn indirect_linear_reader_executes_integer_and_aggregate_with_tail() {
    use std::sync::Arc;
    #[repr(C, align(32))]
    struct Object([u64; 4]);
    #[repr(C, align(32))]
    struct Area([usize; 4]);
    for (preset, limbs) in [("win64_home", 2), ("riscv_save_area", 4)] {
        for aggregate in [false, true] {
            for options in [
                CompileOptions::off(),
                CompileOptions::speed(forge_opt::OptimizationLevel::O2),
            ] {
                let mut registry = forge_abi::builtin::registry().unwrap();
                let mut rules = registry.rules("sysv64").unwrap().clone();
                let mut shape = forge_abi::rules::preset_va_shape(preset).unwrap().clone();
                shape.save = None;
                shape.int_arg.step = Some(8);
                if let Some(forge_abi::rules::VaAggregateDecl::Linear { rule }) =
                    &mut shape.aggregate_arg
                {
                    rule.step = Some(8);
                }
                rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
                registry.insert_rules(rules).unwrap();
                let types = TypeContext::new();
                let ty = if aggregate {
                    types
                        .borrow_mut()
                        .struct_anon(vec![TypeId::I64; limbs], false)
                } else {
                    types.int_ty(limbs as u32 * 64)
                };
                let sig = FunctionSignature::new(&[(TypeId::PTR, "ap")], &[TypeId::I64])
                    .with_calling_convention(CallConvId::named("sysv64"))
                    .with_variadic(true);
                let mut b = FunctionBuilder::new("read_indirect", types, sig);
                let (_, args) = b.create_entry_block();
                let object = b.va_arg(args[0], ty);
                let mut sum = b.const_int(0, TypeId::I64);
                for index in 0..limbs {
                    let part = if aggregate {
                        b.extract_value(object, index as u32)
                    } else {
                        let shift = b.const_big(
                            forge_ir::util::big::Big::from_i128((index * 64) as i128),
                            ty,
                        );
                        let part = b.ushr(object, shift);
                        b.ireduce(part, TypeId::I64)
                    };
                    sum = b.iadd(sum, part);
                }
                let tail = b.va_arg(args[0], TypeId::I64);
                sum = b.iadd(sum, tail);
                b.ret(&[sum]);
                let context = Arc::new(
                    forge_codegen::CompileContext::new(
                        Arc::new(forge_codegen::x86::TargetMachine::new()),
                        options,
                    )
                    .with_abi_registry(Arc::new(registry)),
                );
                let code = CompileSession::from_context(context)
                    .compile(&b.finish().unwrap())
                    .unwrap();
                let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
                let object = Object([33, 77, 11, 19]);
                // 游标指向 8 mod 32 的指针槽；错误使用对象对齐会跳过它。
                let area = Area([0, object.0.as_ptr() as usize, 27, 0]);
                let mut cursor = area.0.as_ptr().wrapping_add(1) as usize;
                // SAFETY: 真实 SysV 指针边界；对象、参数区和可执行内存在调用期间均存活。
                let call: unsafe extern "sysv64" fn(*mut usize) -> u64 =
                    unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(
                    unsafe { call(&mut cursor) },
                    object.0[..limbs].iter().sum::<u64>() + 27
                );
                assert_eq!(cursor, area.0.as_ptr().wrapping_add(3) as usize);
            }
        }
    }
}
