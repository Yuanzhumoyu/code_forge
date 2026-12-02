//! 独立调用者检查混合宽度帧：高半向量、整数和相邻标量必须全部恢复。
use code_forge::backend::CodeSink;
use code_forge::backend::{CompiledFunction, TargetMachine, arm64};
use code_forge::forge_isa_runtime::machine::saved_registers::SavedRegisters;
use code_forge::ir::{Endianness, FuncRef, PReg, RegClass};
use code_forge::{RelocKind, Relocation, SymbolRef};
use forge_tests::exec::qemu_aarch64::{exec_aarch64_code, qemu_aarch64_path};

fn compiled(code: Vec<u8>, relocations: Vec<Relocation>) -> CompiledFunction {
    CompiledFunction {
        target: forge_tests::exec::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code_size: code.len(),
        code,
        relocations,
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

#[test]
fn mixed_width_frame_preserves_full_registers_with_alignment_padding() {
    qemu_aarch64_path().expect("保存区执行验收需要 AArch64 QEMU");
    let machine = arm64::TargetMachine::new();
    let frame = machine.frame_lowering();
    for frame_size in [64, 4096] {
        for reverse in [false, true] {
            let mut regs = vec![
                PReg::new(19, RegClass::GPR(64)),
                PReg::new(8, RegClass::FPR(128)),
                PReg::new(9, RegClass::FPR(64)),
            ];
            if reverse {
                regs.reverse();
            }
            let mut allocation = code_forge::backend::AllocResult::new();
            allocation.fixed_saved_registers = frame
                .fixed_save_layout(
                    &machine.reg_info().register_topology(),
                    0,
                    code_forge::backend::machine::stack::StackBase::aligned(16).unwrap(),
                )
                .unwrap();
            allocation.saved_registers = SavedRegisters::layout(
                regs,
                &machine.reg_info().register_topology(),
                16,
                code_forge::backend::machine::stack::StackBase::aligned(16).unwrap(),
                |r| frame.saved_register_alignment(r),
            )
            .unwrap();
            let mut sink = CodeSink::new(Endianness::Little);
            frame
                .emit_prologue(frame_size, &allocation, &mut sink)
                .unwrap();
            // mov x19,#0; movi v8.16b,#0; movi v9.16b,#0。破坏完整物理值。
            for word in [0xD280_0013u32, 0x4F00_E408, 0x4F00_E409] {
                sink.put_bytes(&word.to_le_bytes());
            }
            frame
                .emit_epilogue(frame_size, &allocation, &mut sink)
                .unwrap();
            let callee = compiled(sink.bytes().to_vec(), vec![]);
            // 手写 A64 指令，独立于 Forge 的布局、寄存器分配及解码器。
            let words = [
                0xD101_03FFu32, // sub sp,sp,#64
                0xF900_1FFE,    // str lr,[sp,#56]
                0xD280_0033,    // mov x19,#1
                0xD280_0069,    // mov x9,#3
                0xF900_03F3,    // str x19,[sp]
                0xF900_07E9,    // str x9,[sp,#8]
                0x3DC0_03E8,    // ldr q8,[sp]
                0xFD40_07E9,    // ldr d9,[sp,#8]
                0x9400_0000,    // bl callee
                0x3D80_03E8,    // str q8,[sp]
                0xFD00_0BE9,    // str d9,[sp,#16]
                0xF940_03E0,    // ldr x0,[sp]
                0xF940_07E9,    // ldr x9,[sp,#8]
                0x8B09_0400,    // add x0,x0,x9,lsl #1
                0xF940_0BE9,    // ldr x9,[sp,#16]
                0x8B09_0800,    // add x0,x0,x9,lsl #2
                0x8B13_0C00,    // add x0,x0,x19,lsl #3；不同权重防止交换槽位仍通过
                0xF940_1FFE,    // ldr lr,[sp,#56]
                0x9101_03FF,    // add sp,sp,#64
                0xD65F_03C0,    // ret
            ];
            let caller = compiled(
                words.into_iter().flat_map(u32::to_le_bytes).collect(),
                vec![Relocation {
                    endian: code_forge::ir::Endianness::Little,
                    offset: 8 * 4,
                    kind: RelocKind::relative(4, 0),
                    symbol: SymbolRef::Function(FuncRef::new(1)),
                    addend: 0,
                    reloc: "".into(),
                }],
            );
            assert_eq!(
                exec_aarch64_code(&[(0, caller), (1, callee)], 0, &[]).unwrap(),
                27,
                "frame={frame_size}, reverse={reverse}"
            );
        }
    }
}
