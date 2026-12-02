//! AAPCS64 隐藏结果指针的独立执行参照。手写指令固定 x8 与 x0 的含义，
//! 不调用 Forge 的 ABI 分类器；两个方向分别验证入口收址和调用点传址。
//! QEMU 缺席时本测试明确失败，不能将未执行报告成通过。
use code_forge::backend::{CompileSession, CompiledArtifact, CompiledFunction, arm64};
use code_forge::prelude::*;
use forge_tests::exec::image::ImageFunction;
use forge_tests::exec::qemu_aarch64::{exec_aarch64_mixed, qemu_aarch64_path};

fn machine_code(words: &[u32]) -> CompiledFunction {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    CompiledFunction {
        target: forge_tests::exec::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code_size: code.len(),
        code,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: Vec::new(),
    }
}

fn execute(caller: ImageFunction<'_>, callee: ImageFunction<'_>) {
    qemu_aarch64_path().expect("abi_sret 验收需要 qemu-system-aarch64");
    let value = exec_aarch64_mixed(&[caller, callee], 0, &[]).expect("AAPCS64 sret 执行");
    assert_eq!(value, 73);
}

#[test]
fn aapcs64_sret_entry_keeps_x0_for_the_first_user_argument() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let signature = FunctionSignature::new(&[(TypeId::I64, "value")], &[triple]);
    let mut builder = FunctionBuilder::new("make_triple", types, signature);
    let (_, args) = builder.create_entry_block();
    let slot = builder.alloca(triple, 1);
    for index in 0..3 {
        let index = builder.constant(index as i64);
        let address = builder.gep(slot, &[index], TypeId::I64);
        builder.store(args[0], address);
    }
    let result = builder.load(slot, triple);
    builder.ret(&[result]);
    let callee: CompiledArtifact = CompileSession::new(arm64::TargetMachine::new())
        .compile(&builder.finish().unwrap())
        .unwrap();
    assert_eq!(
        callee
            .signature
            .entry_plan
            .hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .unwrap()
            .slot,
        8
    );
    assert_eq!(
        callee.signature.entry_plan.args[1]
            .place
            .as_reg()
            .unwrap()
            .slot,
        0
    );
    let mut caller = machine_code(&[
        0xD100_C3FF, // sub sp, sp, #48：24 字节缓冲与保存的 lr 不重叠，保持 16 对齐
        0xF900_17FE, // str x30, [sp, #40]
        0x9100_03E8, // mov x8, sp：隐藏结果地址
        0xD280_0920, // mov x0, #73：首个用户参数
        0x9400_0000, // bl callee，下面按 @1 重定位
        0xF940_0BE0, // ldr x0, [sp, #16]：独立观察第三字段
        0xF940_17FE, // ldr x30, [sp, #40]
        0x9100_C3FF, // add sp, sp, #48
        0xD65F_03C0, // ret
    ]);
    caller.relocations.push(code_forge::Relocation {
        endian: code_forge::ir::Endianness::Little,
        offset: 16,
        kind: code_forge::RelocKind::relative(4, 0),
        symbol: code_forge::SymbolRef::Function(FuncRef::new(1)),
        addend: 0,
        reloc: "".into(),
    });
    execute(
        ImageFunction::Code {
            id: 0,
            code: &caller,
            patcher: Some(&arm64::RelocPatcherImpl),
        },
        ImageFunction::Compiled {
            id: 1,
            artifact: &callee,
        },
    );
}

#[test]
fn aapcs64_sret_call_sets_x8_without_shifting_the_user_argument() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let signature = FunctionSignature::new(&[], &[TypeId::I64]);
    let mut builder = FunctionBuilder::new("call_triple", types, signature);
    builder.create_entry_block();
    let value = builder.constant(73i64);
    let result = builder.call(FuncRef::new(1), &[value], &[triple])[0];
    let field = builder.extract_value(result, 2);
    builder.ret(&[field]);
    let caller = CompileSession::new(arm64::TargetMachine::new())
        .compile(&builder.finish().unwrap())
        .unwrap();
    let callee = machine_code(&[
        0xF900_0100, // str x0, [x8]
        0xF900_0500, // str x0, [x8, #8]
        0xF900_0900, // str x0, [x8, #16]
        0xD65F_03C0, // ret；AAPCS64 不要求返回缓冲地址
    ]);
    execute(
        ImageFunction::Compiled {
            id: 0,
            artifact: &caller,
        },
        ImageFunction::Code {
            id: 1,
            code: &callee,
            patcher: Some(&arm64::RelocPatcherImpl),
        },
    );
}
