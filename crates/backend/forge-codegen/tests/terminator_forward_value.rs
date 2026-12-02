//! 支配关系来自 CFG，不取决于基本块的物理布局顺序。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::{CallConvId, Function, FunctionBuilder, FunctionSignature, TypeContext, TypeId};

fn branch(conv: &str, bitcast: bool) -> Function {
    let mut b = FunctionBuilder::new(
        "later_definition",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I64, "condition")], &[TypeId::I64])
            .with_calling_convention(CallConvId::named(conv)),
    );
    let (_, params) = b.create_entry_block();
    let use_block = b.create_block();
    let yes = b.create_block();
    let no = b.create_block();
    let definition = b.create_block();
    b.jump(definition, &[]);
    b.switch_to_block(definition);
    let mut condition = b.ireduce(params[0], TypeId::BOOL);
    if bitcast {
        condition = b.bitcast(condition, TypeId::BOOL);
    }
    b.jump(use_block, &[]);
    b.switch_to_block(use_block);
    b.branch(condition, yes, &[], no, &[]);
    b.switch_to_block(yes);
    let one = b.const_int(17, TypeId::I64);
    b.ret(&[one]);
    b.switch_to_block(no);
    let zero = b.const_int(29, TypeId::I64);
    b.ret(&[zero]);
    let mut f = b.finish().unwrap();
    // Builder 按插入顺序布置块，显式让使用块先于支配它的定义块。
    f.layout.block_order = vec![f.entry_block.unwrap(), use_block, yes, no, definition];
    f
}

fn narrow_load(conv: &str, ty: TypeId, block_param: bool) -> Function {
    let mut b = FunctionBuilder::new(
        "later_narrow_load",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::PTR, "address")], &[TypeId::I64])
            .with_calling_convention(CallConvId::named(conv)),
    );
    let (entry, params) = b.create_entry_block();
    let parameter_types = [ty];
    let (use_block, carried) =
        b.create_block_with_tys(if block_param { &parameter_types } else { &[] });
    let definition = b.create_block();
    b.switch_to_block(entry);
    b.jump(definition, &[]);
    b.switch_to_block(definition);
    let loaded = b.load(params[0], ty);
    let arguments = [loaded];
    b.jump(use_block, if block_param { &arguments } else { &[] });
    b.switch_to_block(use_block);
    let value = if block_param { carried[0] } else { loaded };
    let extended = b.uextend(value, TypeId::I64);
    b.ret(&[extended]);
    let mut f = b.finish().unwrap();
    f.layout.block_order = vec![entry, use_block, definition];
    f
}

#[test]
fn narrow_forward_loads_and_block_params_compile_for_independent_targets() {
    for ty in [TypeId::I8, TypeId::I16, TypeId::I32] {
        for block_param in [false, true] {
            CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(CompileOptions::off())
                .compile(&narrow_load("win64", ty, block_param))
                .unwrap();
            CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                .with_options(CompileOptions::off())
                .compile(&narrow_load("aapcs64", ty, block_param))
                .unwrap();
            CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                .with_options(CompileOptions::off())
                .compile(&narrow_load("lp64d", ty, block_param))
                .unwrap();
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn narrow_forward_loads_and_block_params_preserve_unsigned_bits() {
    for (ty, mask) in [
        (TypeId::I8, u8::MAX as u64),
        (TypeId::I16, u16::MAX as u64),
        (TypeId::I32, u32::MAX as u64),
    ] {
        for block_param in [false, true] {
            let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(CompileOptions::off())
                .compile(&narrow_load("win64", ty, block_param))
                .unwrap();
            let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
            // SAFETY: Win64 指针到 u64 的签名一致；代码和输入均持有到调用结束。
            let call =
                unsafe { memory.get_fn::<unsafe extern "win64" fn(*const u8) -> u64>(0) }.unwrap();
            for input in [0u64, 1, 0x80, 0x8000, 0x8000_0000, u64::MAX] {
                let bytes = input.to_le_bytes();
                assert_eq!(unsafe { call(bytes.as_ptr()) }, input & mask);
            }
        }
    }
}

#[test]
fn branch_forward_values_compile_for_independent_targets() {
    for bitcast in [false, true] {
        CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(CompileOptions::off())
            .compile(&branch("win64", bitcast))
            .unwrap();
        CompileSession::new(forge_codegen::arm64::TargetMachine::new())
            .with_options(CompileOptions::off())
            .compile(&branch("aapcs64", bitcast))
            .unwrap();
        CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
            .with_options(CompileOptions::off())
            .compile(&branch("lp64d", bitcast))
            .unwrap();
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn branch_forward_value_executes_both_edges() {
    for bitcast in [false, true] {
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(CompileOptions::off())
            .compile(&branch("win64", bitcast))
            .unwrap();
        let memory = forge_isa_runtime::ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 独立确定的 Win64 单整数边界，机器码与内存持有到所有调用结束。
        let call = unsafe { memory.get_fn::<unsafe extern "win64" fn(u64) -> u64>(0) }.unwrap();
        for input in [0, 1, 2, 3, u64::MAX] {
            assert_eq!(unsafe { call(input) }, if input & 1 == 1 { 17 } else { 29 });
        }
    }
}
