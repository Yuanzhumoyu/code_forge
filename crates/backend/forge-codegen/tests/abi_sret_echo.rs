//! 以独立机器码调用约定检查结果缓冲的地址回送；不会把返回地址当指针解引用。
//! 回送寄存器正确但缓冲未写、缓冲写对但地址未回送，都必须失败。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]

use forge_codegen::{CompileContext, CompileOptions, CompileSession};
use forge_ir::{
    CallConvId, ConvName, FunctionBuilder, FunctionSignature, ParamAttributes, TypeContext, TypeId,
};
use forge_isa_runtime::ExecutableMemory;
use std::sync::Arc;

fn clobber(conv: ConvName) -> ExecutableMemory {
    // 两段独立的叶函数只改本约定的 volatile 寄存器。返回 0，同时确定性地清掉
    // 输入 sret 槽，避免测试依赖 Rust 优化器“碰巧”保留或覆盖该寄存器。
    let bytes: &[u8] = match conv {
        ConvName::Win64 => &[0x31, 0xc9, 0x31, 0xc0, 0xc3], // xor ecx,ecx; xor eax,eax; ret
        ConvName::SysV64 => &[0x31, 0xff, 0x31, 0xc0, 0xc3], // xor edi,edi; xor eax,eax; ret
        _ => unreachable!(),
    };
    ExecutableMemory::new(bytes).unwrap()
}

fn nested_call(builder: &mut FunctionBuilder, target: &ExecutableMemory) {
    let address = builder.constant(target.as_ptr() as usize as u64);
    let address = builder.inttoptr(address, TypeId::PTR);
    builder.call_indirect(address, &[], &[TypeId::I64]);
}

fn compile_sret(conv: ConvName, explicit: bool, target: &ExecutableMemory) -> forge_ir::Function {
    let types = TypeContext::new();
    let aggregate = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let signature = if explicit {
        FunctionSignature::new(&[(TypeId::PTR, "out")], &[])
    } else {
        FunctionSignature::new(&[], &[aggregate])
    }
    .with_calling_convention(CallConvId::builtin(conv));
    let mut builder = FunctionBuilder::new("echo", types, signature);
    let (_, args) = builder.create_entry_block();
    let output = if explicit {
        args[0]
    } else {
        builder.alloca(aggregate, 1)
    };
    for (index, number) in [71i64, 72, 73].into_iter().enumerate() {
        let index = builder.constant(index as i64);
        let ptr = builder.gep(output, &[index], TypeId::I64);
        let value = builder.constant(number);
        builder.store(value, ptr);
    }
    nested_call(&mut builder, target);
    if explicit {
        // 此调用之后，IR 已不再读取 out；只有 ABI 的隐藏返回 Use 能延长活区间。
        builder.ret(&[]);
    } else {
        let result = builder.load(output, aggregate);
        builder.ret(&[result]);
    }
    let mut function = builder.finish().unwrap();
    if explicit {
        function.param_attrs = vec![ParamAttributes {
            sret: Some(aggregate),
            ..Default::default()
        }];
    }
    function
}

#[test]
fn sret_echo_survives_nested_calls() {
    for conv in [ConvName::Win64, ConvName::SysV64] {
        let target = clobber(conv);
        for explicit in [false, true] {
            let function = compile_sret(conv, explicit, &target);
            let forge_codegen::CompiledArtifact {
                function: code,
                signature,
                ..
            } = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .compile(&function)
                .unwrap();
            assert_eq!(
                signature.entry_plan.hidden.sret_echo.as_ref().unwrap().name,
                "RAX"
            );
            let memory = ExecutableMemory::new(&code.code).unwrap();
            let mut output = [0i64; 3];
            let ptr = output.as_mut_ptr();
            // SAFETY: 按物理签名调用：隐藏参数在 RCX/RDI，指针回送在 RAX。
            // 输出有三个可写 i64；所有生成代码及嵌套调用目标活到调用结束。
            let returned = unsafe {
                match conv {
                    ConvName::Win64 => memory
                        .get_fn::<unsafe extern "win64" fn(*mut i64) -> *mut i64>(0)
                        .unwrap()(ptr),
                    ConvName::SysV64 => memory
                        .get_fn::<unsafe extern "sysv64" fn(*mut i64) -> *mut i64>(0)
                        .unwrap()(ptr),
                    _ => unreachable!(),
                }
            };
            assert_eq!(returned, ptr, "{conv:?}, explicit={explicit}");
            assert_eq!(output, [71, 72, 73]);
        }
    }
}

#[test]
fn vector_sret_preserves_buffer_across_nested_call() {
    // 本文件的执行档明确要求 AVX；缺少能力时失败，避免“未执行却通过”的计数。
    assert!(
        std::is_x86_feature_detected!("avx"),
        "此执行回归需要 AVX 宿主"
    );
    let target = clobber(ConvName::Win64);
    let types = TypeContext::new();
    let vector = types.vector_ty(TypeId::F32, 8);
    let signature = FunctionSignature::new(&[], &[vector])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut builder = FunctionBuilder::new("vector_echo", types, signature);
    builder.create_entry_block();
    nested_call(&mut builder, &target);
    let value = builder.const_vector(vec![1f32, 2., 3., 4., 5., 6., 7., 8.]);
    builder.ret(&[value]);
    let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .compile(&builder.finish().unwrap())
        .unwrap();
    let memory = ExecutableMemory::new(&code.function.code).unwrap();
    let mut output = [0f32; 8];
    let ptr = output.as_mut_ptr();
    // SAFETY: Win64 隐藏输出地址在 RCX，缓冲可写 32 字节；返回的 RAX 只用于比较。
    let call =
        unsafe { memory.get_fn::<unsafe extern "win64" fn(*mut f32) -> *mut f32>(0) }.unwrap();
    assert_eq!(unsafe { call(ptr) }, ptr);
    assert_eq!(output, [1., 2., 3., 4., 5., 6., 7., 8.]);
}

#[test]
fn custom_sret_echo_register_is_honored() {
    for inreg in [false, true] {
        for options in [
            CompileOptions::off(),
            CompileOptions::speed(forge_opt::OptimizationLevel::O2),
        ] {
            custom_sret_echo(inreg, options);
        }
    }
}

fn custom_sret_echo(inreg: bool, options: CompileOptions) {
    let target = clobber(ConvName::Win64);
    let mut function = compile_sret(ConvName::Win64, true, &target);
    function.param_attrs[0].inreg = inreg;
    function.calling_convention = CallConvId::named("echo_r9");
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("win64").unwrap().clone();
    rules.name = "echo_r9".into();
    rules.aliases.clear();
    rules.hidden.sret[0].inreg = inreg;
    rules.hidden.sret[0].echo = Some(forge_abi::PoolSlot {
        pool: "echo".into(),
        slot: 1,
    });
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
    binding.conv = "echo_r9".into();
    binding.pools.insert(
        "echo".into(),
        ["R8", "R9"]
            .into_iter()
            .map(|name| forge_abi::binding::RegSelector::Name(name.into()))
            .collect(),
    );
    registry.insert_binding(binding).unwrap();
    let context = Arc::new(
        CompileContext::new(Arc::new(forge_codegen::x86::TargetMachine::new()), options)
            .with_abi_registry(Arc::new(registry)),
    );
    let code = CompileSession::from_context(context)
        .compile(&function)
        .unwrap();
    let memory = ExecutableMemory::new(&code.function.code).unwrap();
    // 手写 Win64 包装器：预留 shadow+对齐空间，call 生成函数，mov rax,r9 后返回。
    // 普通整数返回池仍为 RAX，故此用例能发现错误借用普通返回槽的实现。
    let mut bytes = vec![0x48, 0x83, 0xec, 0x28, 0x48, 0xb8];
    bytes.extend_from_slice(&(memory.as_ptr() as usize as u64).to_le_bytes());
    bytes.extend_from_slice(&[0xff, 0xd0, 0x4c, 0x89, 0xc8, 0x48, 0x83, 0xc4, 0x28, 0xc3]);
    let wrapper = ExecutableMemory::new(&bytes).unwrap();
    let mut output = [0i64; 3];
    let ptr = output.as_mut_ptr();
    // SAFETY: 包装器把自定义 R9 输出转成原生 Win64 返回；缓冲和三个代码所有者均存活。
    let call =
        unsafe { wrapper.get_fn::<unsafe extern "win64" fn(*mut i64) -> *mut i64>(0) }.unwrap();
    assert_eq!(unsafe { call(ptr) }, ptr);
    assert_eq!(output, [71, 72, 73]);
}
