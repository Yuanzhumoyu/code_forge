//! 真正的 RISC-V 后端必须能消费字段表示及整数回退，不仅是 ABI 计划能通过。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;

#[test]
fn floating_fallback_and_mixed_fields_compile_for_entries_and_returns() {
    for members in [
        vec![TypeId::F64],
        vec![TypeId::F32, TypeId::F64],
        vec![TypeId::F64, TypeId::I64],
        vec![TypeId::I64, TypeId::F64],
    ] {
        for (ints, floats) in [(0, 0), (0, 7), (0, 8), (7, 8), (8, 0)] {
            let types = TypeContext::new();
            let ty = if members.len() == 1 {
                members[0]
            } else {
                types.borrow_mut().struct_anon(members.clone(), false)
            };
            let mut params = vec![(TypeId::I64, "i"); ints];
            params.extend(vec![(TypeId::F64, "f"); floats]);
            params.push((ty, "object"));
            let sig = FunctionSignature::new(&params, &[ty])
                .with_calling_convention(CallConvId::named("lp64d"));
            let mut builder = FunctionBuilder::new("identity", types, sig);
            let (_, values) = builder.create_entry_block();
            builder.ret(&[values[ints + floats]]);
            let function = builder.finish().unwrap();
            for options in [
                CompileOptions::off(),
                CompileOptions::speed(forge_opt::OptimizationLevel::O2),
            ] {
                let code = CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                    .with_options(options)
                    .compile(&function)
                    .unwrap_or_else(|error| {
                        panic!("{members:?}, ints={ints}, floats={floats}: {error}")
                    });
                assert!(!code.function.code.is_empty());
            }
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn resource_fallback_executes_with_independent_integer_bit_pattern_caller() {
    use std::sync::Arc;
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut registry = forge_abi::builtin::registry().unwrap();
        let mut rules = registry.rules("sysv64").unwrap().clone();
        // 复用数据驱动分类，仍使用宿主真实 SysV 栈和返回规则。第九个浮点值的
        // 入口因此是整数池首槽；独立 Rust 调用者用 u64 交付相同位模式。
        rules.classify = registry.rules("lp64d").unwrap().classify.clone();
        registry.insert_rules(rules).unwrap();
        let types = TypeContext::new();
        let sig = FunctionSignature::new(&[(TypeId::F64, "value"); 9], &[TypeId::F64])
            .with_calling_convention(CallConvId::named("sysv64"));
        let mut builder = FunctionBuilder::new("ninth", types, sig);
        let (_, values) = builder.create_entry_block();
        let sum = values[1..]
            .iter()
            .fold(values[0], |sum, &value| builder.fadd(sum, value));
        builder.ret(&[sum]);
        let context = forge_codegen::CompileContext::new(
            Arc::new(forge_codegen::x86::TargetMachine::new()),
            options,
        )
        .with_abi_registry(Arc::new(registry));
        let code = CompileSession::from_context(Arc::new(context))
            .compile(&builder.finish().unwrap())
            .unwrap();
        assert!(code.function.relocations.is_empty());
        let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 八个浮点寄存器加一个整数位模式，无外部引用；函数只求和并返回。
        let call: unsafe extern "sysv64" fn(f64, f64, f64, f64, f64, f64, f64, f64, u64) -> f64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { call(1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 22.25, 71.5f64.to_bits()) },
            121.75
        );
    }
}
