//! 被调方独立手写指令：保留 d8..d15，清除 q8..q15 的高半部。
//! 调用方必须根据保存宽度安置跨调用值，不能依赖被调方碰巧未改寄存器。
use code_forge::backend::{CompileOptions, CompileSession, CompiledFunction, arm64};
use code_forge::prelude::*;
use forge_tests::exec::image::ImageFunction;
use forge_tests::exec::qemu_aarch64::{exec_aarch64_mixed, qemu_aarch64_path};

fn caller(wide: bool) -> Function {
    let types = TypeContext::new();
    let value_ty = if wide { TypeId::V128_I64 } else { TypeId::F64 };
    let mut b = FunctionBuilder::new(
        "caller",
        types,
        FunctionSignature::new(
            &[(TypeId::PTR, "input"), (TypeId::PTR, "output")],
            &[TypeId::I64],
        ),
    );
    let (_, p) = b.create_entry_block();
    // 标量浮点使用已有 Fload/Fstore 通道；向量仍使用通用向量访存。
    // 普通整数 Load 选 GPR 指令，不能把浮点值分配到 FPR 后再借它回填。
    let value = if wide {
        b.load(p[0], value_ty)
    } else {
        b.fload(p[0], value_ty)
    };
    b.call(FuncRef::new(1), &[], &[]);
    if wide {
        b.store(value, p[1]);
    } else {
        b.fstore(value, p[1]);
    }
    let result = b.constant(1i64);
    b.ret(&[result]);
    b.finish().unwrap()
}

#[test]
fn live_values_survive_real_partial_register_clobbers() {
    qemu_aarch64_path().expect("调用破坏范围验收需要 AArch64 QEMU");
    // fmov dN,dN：保留低 64 位，同时将其余向量位清零。调用者保存义务不受损。
    let mut words: Vec<u32> = (8..16).map(|r| 0x1E60_4000 | (r << 5) | r).collect();
    // 其它向量寄存器全部易失，防止分配器错误选了它们而测试仍然通过。
    words.extend(
        (0..32)
            .filter(|r| !(8..16).contains(r))
            .map(|r| 0x4F00_E400 | r),
    );
    words.push(0xD65F_03C0);
    let bytes: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let callee = CompiledFunction {
        target: forge_tests::exec::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code_size: bytes.len(),
        code: bytes,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        for wide in [false, true] {
            let caller = CompileSession::new(arm64::TargetMachine::new())
                .with_options(options.clone())
                .compile(&caller(wide))
                .unwrap();
            // QEMU 参数为整数地址，独立入口在自己的栈上准备输入与输出对象。
            let entry_words = [
                0xD101_03FFu32,                               // sub sp,sp,#64
                0xF900_1FFE,                                  // str lr,[sp,#56]
                0xD280_0249,                                  // mov x9,#18
                0xF900_03E9,                                  // str x9,[sp]
                0xD280_06A9,                                  // mov x9,#53
                0xF900_07E9,                                  // str x9,[sp,#8]
                0x9100_03E0,                                  // mov x0,sp
                0x9100_43E1,                                  // add x1,sp,#16
                0x9400_0000,                                  // bl caller
                0xF940_0BE0,                                  // ldr x0,[sp,#16]
                if wide { 0xF940_0FE9 } else { 0xD280_0009 }, // high output / zero
                0x8B09_0000,                                  // add x0,x0,x9
                0xF940_1FFE,                                  // ldr lr,[sp,#56]
                0x9101_03FF,                                  // add sp,sp,#64
                0xD65F_03C0,
            ];
            let bytes: Vec<_> = entry_words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let entry = CompiledFunction {
                target: forge_tests::exec::artifact::target(
                    "arm64",
                    code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
                    &[32, 64],
                ),
                alignment: 4,
                code_size: bytes.len(),
                code: bytes,
                relocations: vec![code_forge::Relocation {
                    endian: code_forge::ir::Endianness::Little,
                    offset: 32,
                    kind: code_forge::RelocKind::relative(4, 0),
                    symbol: code_forge::SymbolRef::Function(FuncRef::new(2)),
                    addend: 0,
                    reloc: "".into(),
                }],
                line_entries: vec![],
                cfi: None,
                stack_objects: vec![],
            };
            let value = exec_aarch64_mixed(
                &[
                    ImageFunction::Code {
                        id: 0,
                        code: &entry,
                        patcher: Some(&arm64::RelocPatcherImpl),
                    },
                    ImageFunction::Code {
                        id: 1,
                        code: &callee,
                        patcher: Some(&arm64::RelocPatcherImpl),
                    },
                    ImageFunction::Compiled {
                        id: 2,
                        artifact: &caller,
                    },
                ],
                0,
                &[],
            )
            .unwrap();
            assert_eq!(
                value,
                if wide { 71 } else { 18 },
                "wide={wide}, options={options:?}"
            );
        }
    }
}
