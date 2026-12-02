//! 独立 AAPCS64 调用者钉住参数位置，避免 Forge 两端共享错误仍自洽。
//! 手写机器码只构造标量参数；此测试不代表聚合变参 ABI 已完成。
use code_forge::backend::{CompileOptions, CompileSession, CompiledFunction, arm64};
use code_forge::prelude::*;
use forge_tests::exec::image::ImageFunction;
use forge_tests::exec::qemu_aarch64::{exec_aarch64_mixed, qemu_aarch64_path};

fn caller(fixed_gp: u32, fixed_fp: u32) -> CompiledFunction {
    // 前八个参数使用 x0..x7/d0..d7，溢出区从调用点 sp 开始。
    // 所有命名值置零；非零值只放在首个未命名位置，错误初值会读零。
    let mut words = vec![0xD101_03FF, 0xF900_1FFE]; // sub sp,#64; str lr,[sp,#56]
    words.extend((0..8).map(|reg| 0xD280_0000 | reg)); // mov xN,#0
    words.extend((0..8).map(|reg| 0x9E67_03E0 | reg)); // fmov dN,xzr
    words.extend((0..6).map(|slot| 0xF900_03FF | (slot << 10))); // str xzr,[sp,#slot*8]
    let mut stack_slots = fixed_gp.saturating_sub(8) + fixed_fp.saturating_sub(8);
    let gp_value = 0xD280_0000 | (17 << 5);
    if fixed_gp < 8 {
        words.push(gp_value | fixed_gp);
    } else {
        words.push(gp_value | 9);
        words.push(0xF900_03E9 | (stack_slots << 10));
        stack_slots += 1;
    }
    // 5.0 的 IEEE-754 位图 0x4014_0000_0000_0000，按位搬运到 FP 或栈。
    words.push(0xD2E8_0289); // movz x9,#0x4014,lsl #48
    if fixed_fp < 8 {
        words.push(0x9E67_0120 | fixed_fp); // fmov dN,x9
    } else {
        words.push(0xF900_03E9 | (stack_slots << 10));
    }
    let call_offset = words.len() * 4;
    words.extend([0x9400_0000, 0xF940_1FFE, 0x9101_03FF, 0xD65F_03C0]);
    let code: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    CompiledFunction {
        target: forge_tests::exec::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code_size: code.len(),
        code,
        relocations: vec![code_forge::Relocation {
            endian: code_forge::ir::Endianness::Little,
            offset: call_offset,
            kind: code_forge::RelocKind::relative(4, 0),
            symbol: code_forge::SymbolRef::Function(FuncRef::new(1)),
            addend: 0,
            reloc: "".into(),
        }],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

#[test]
fn aapcs64_scalar_start_matches_independent_caller() {
    qemu_aarch64_path().expect("abi_va_start 验收需要 qemu-system-aarch64");
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        for (gp, fp) in [(1, 0), (0, 1), (7, 7), (8, 8), (9, 9)] {
            let params: Vec<_> = (0..gp)
                .map(|_| (TypeId::I64, "gp"))
                .chain((0..fp).map(|_| (TypeId::F64, "fp")))
                .collect();
            let sig = FunctionSignature::new(&params, &[TypeId::I64]).with_variadic(true);
            let mut b = FunctionBuilder::new("read_scalar_va", TypeContext::new(), sig);
            b.create_entry_block();
            let ap = b.va_start();
            let integer = b.va_arg(ap, TypeId::I64);
            let float = b.va_arg(ap, TypeId::F64);
            let float = b.fptosi(float, TypeId::I64);
            let sum = b.iadd(integer, float);
            b.ret(&[sum]);
            let callee = CompileSession::new(arm64::TargetMachine::new())
                .with_options(options.clone())
                .compile(&b.finish().unwrap())
                .unwrap();
            let caller = caller(gp, fp);
            let result = exec_aarch64_mixed(
                &[
                    ImageFunction::Code {
                        id: 0,
                        code: &caller,
                        patcher: Some(&arm64::RelocPatcherImpl),
                    },
                    ImageFunction::Compiled {
                        id: 1,
                        artifact: &callee,
                    },
                ],
                0,
                &[],
            )
            .unwrap();
            assert_eq!(result, 22, "fixed GP={gp}, FP={fp}, {options:?}");
        }
    }
}
