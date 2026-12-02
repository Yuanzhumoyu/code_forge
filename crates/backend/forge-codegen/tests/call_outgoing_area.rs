//! 传出区由调用计划决定：零参数和全寄存器参数同样可能要求调用方预留空间。
use forge_codegen::CompileSession;
use forge_ir::{
    CallConvId, ConvName, FuncRef, FunctionBuilder, FunctionSignature, TypeContext, TypeId,
};

#[test]
fn explicit_outgoing_address_reserves_bytes_on_each_machine() {
    use forge_ir::{Immediate, InstFlags, Opcode};
    for conv in [ConvName::Win64, ConvName::Aapcs64, ConvName::Lp64d] {
        let mut b = FunctionBuilder::new(
            "outgoing",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::PTR])
                .with_calling_convention(CallConvId::builtin(conv)),
        );
        let (block, _) = b.create_entry_block();
        let zero = b.const_int(0, TypeId::I8);
        let ptr = b.inttoptr(zero, TypeId::PTR);
        b.ret(&[ptr]);
        let mut f = b.finish().unwrap();
        let inst = f.make_inst(
            Opcode::OutgoingArgAddr,
            block,
            smallvec::smallvec![],
            smallvec::smallvec![Immediate::Uint(37)],
            &[TypeId::PTR],
            InstFlags::NONE,
        );
        f.ret(block, [f.dfg.inst_data(inst).results[0]]);
        let bytes = match conv {
            ConvName::Win64 => {
                CompileSession::new(forge_codegen::x86::TargetMachine::new())
                    .compile_with_alloc(&f)
                    .unwrap()
                    .1
                    .stack_arg_bytes
            }
            ConvName::Aapcs64 => {
                CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                    .compile_with_alloc(&f)
                    .unwrap()
                    .1
                    .stack_arg_bytes
            }
            ConvName::Lp64d => {
                CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                    .compile_with_alloc(&f)
                    .unwrap()
                    .1
                    .stack_arg_bytes
            }
            _ => unreachable!(),
        };
        assert!(bytes >= 37, "{conv:?}: {bytes}");
    }
}

#[test]
fn every_call_reserves_its_planned_area() {
    for conv in [
        ConvName::Win64,
        ConvName::SysV64,
        ConvName::Aapcs64,
        ConvName::Lp64d,
    ] {
        for count in [0, 1, 4, 5, 9] {
            for indirect in [false, true] {
                let mut b = FunctionBuilder::new(
                    "caller",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[])
                        .with_calling_convention(CallConvId::builtin(conv)),
                );
                b.create_entry_block();
                let args: Vec<_> = (0..count).map(|n| b.const_int(n, TypeId::I32)).collect();
                if indirect {
                    let zero = b.const_int(0, TypeId::I32);
                    let ptr = b.inttoptr(zero, TypeId::PTR);
                    b.call_indirect(ptr, &args, &[]);
                } else {
                    b.call(FuncRef::new(0), &args, &[]);
                }
                b.ret(&[]);
                let f = b.finish().unwrap();
                let alloc = match conv {
                    ConvName::Win64 | ConvName::SysV64 => {
                        CompileSession::new(forge_codegen::x86::TargetMachine::new())
                            .compile_with_alloc(&f)
                            .unwrap()
                            .1
                    }
                    ConvName::Aapcs64 => {
                        CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                            .compile_with_alloc(&f)
                            .unwrap()
                            .1
                    }
                    ConvName::Lp64d => {
                        CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                            .compile_with_alloc(&f)
                            .unwrap()
                            .1
                    }
                    _ => unreachable!(),
                };
                // 独立 ABI 期望值；I32 实参占用的是目标 ABI 栈槽，不能按 IR 类型大小计数。
                let (registers, home) = match conv {
                    ConvName::Win64 => (4, 32),
                    ConvName::SysV64 => (6, 0),
                    _ => (8, 0),
                };
                let expected = home + (count - registers).max(0) as u32 * 8;
                assert!(
                    alloc.stack_arg_bytes >= expected,
                    "{conv:?}, count={count}, indirect={indirect}: {} < {expected}",
                    alloc.stack_arg_bytes
                );
                if count <= registers {
                    assert_eq!(alloc.stack_arg_bytes, home);
                }
            }
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn callee_can_write_all_home_slots_without_corrupting_caller() {
    use forge_codegen::CompileOptions;
    use forge_isa_runtime::ExecutableMemory;
    // 合法 Win64 叶函数写满四个 home 槽，既不借用非易失寄存器也不改返回地址。
    let leaf = ExecutableMemory::new(&[
        0x48, 0xc7, 0x44, 0x24, 0x08, 0, 0, 0, 0, 0x48, 0xc7, 0x44, 0x24, 0x10, 0, 0, 0, 0, 0x48,
        0xc7, 0x44, 0x24, 0x18, 0, 0, 0, 0, 0x48, 0xc7, 0x44, 0x24, 0x20, 0, 0, 0, 0, 0xc3,
    ])
    .unwrap();
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let mut b = FunctionBuilder::new(
            "caller",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I64])
                .with_calling_convention(CallConvId::builtin(ConvName::Win64)),
        );
        b.create_entry_block();
        let slot = b.alloca(TypeId::I64, 1);
        let value = b.const_int(42, TypeId::I64);
        b.store(value, slot);
        let address = b.const_int(leaf.as_ptr() as i64, TypeId::I64);
        let ptr = b.inttoptr(address, TypeId::PTR);
        b.call_indirect(ptr, &[], &[]);
        let result = b.load(slot, TypeId::I64);
        b.ret(&[result]);
        let (code, alloc) = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile_with_alloc(&b.finish().unwrap())
            .unwrap();
        assert_eq!(alloc.stack_arg_bytes, 32);
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 显式 Win64 无参签名；caller 和 leaf 均活到调用结束，所有局部访问在帧内。
        let call = unsafe { memory.get_fn::<unsafe extern "win64" fn() -> i64>(0) }.unwrap();
        assert_eq!(unsafe { call() }, 42);
    }
}
