//! 分支松弛读取最终重定位，独立检查大端100位和混合字长的真实局部边界。
use forge_codegen::{AllocResult, CodeSink, TargetMachine, machine::encoder::TargetEncoder};
use forge_ir::Endianness;
use std::collections::BTreeSet;

include!("isa/declarations/label_relaxation.rs");

#[test]
fn mixed_non_byte_multiple_instruction_widths_bind_real_boundaries() {
    use label_sequence_mixed::{Encoder, assemble};
    let machine = label_sequence_mixed::TargetMachine::new();
    let mut sink = CodeSink::new(Endianness::Big);
    sink.set_label_relaxations(BTreeSet::from([0]));
    sink.set_patcher(machine.reloc_patcher().unwrap());
    Encoder
        .encode(
            &assemble("bne R0, R1, 0").unwrap(),
            &AllocResult::default(),
            &mut sink,
        )
        .unwrap();
    sink.put_bytes(&[0; 40]);
    sink.bind_label(forge_ir::Block::new(0));
    let (code, _) = sink.finish().unwrap();
    assert_eq!(code.len(), 55);
    assert_eq!(code[1] & 63, 15);
    assert_eq!(i32::from_be_bytes(code[5..9].try_into().unwrap()), 55 - 2);
}

#[test]
fn cascading_relaxation_converges_and_retains_the_short_form_when_possible() {
    use label_sequence100::{Encoder, assemble};
    let machine = label_sequence100::TargetMachine::new();
    let mut selected = BTreeSet::new();
    let mut history = Vec::new();
    let mut rounds = 0;
    loop {
        rounds += 1;
        assert!(rounds <= 3, "单调扩展必须有限收敛");
        history.push(selected.clone());
        let mut sink = CodeSink::new(Endianness::Big);
        sink.set_label_relaxations(selected.clone());
        sink.set_patcher(machine.reloc_patcher().unwrap());
        for target in [0, 1] {
            Encoder
                .encode(
                    &assemble(&format!("bne R0, R1, {target}")).unwrap(),
                    &AllocResult::default(),
                    &mut sink,
                )
                .unwrap();
        }
        sink.put_bytes(&[0; 100]);
        sink.bind_label(forge_ir::Block::new(0));
        sink.put_bytes(&[0; 74]);
        sink.bind_label(forge_ir::Block::new(1));
        if let Some(next) = sink.required_label_relaxations().unwrap() {
            selected = next;
            continue;
        }
        let (code, relocs) = sink.finish().unwrap();
        assert!(relocs.is_empty());
        assert_eq!(code.len(), 226);
        // 100位编码占13字节；相反条件跳过两条指令，而不是固定8字节。
        assert_eq!(code[3], 26);
        assert_eq!(code[26 + 3], 26);
        assert_eq!(
            i32::from_be_bytes(code[16..20].try_into().unwrap()),
            152 - 13
        );
        assert_eq!(
            i32::from_be_bytes(code[42..46].try_into().unwrap()),
            226 - 39
        );
        break;
    }
    assert_eq!(
        history,
        [BTreeSet::new(), BTreeSet::from([1]), BTreeSet::from([0, 1])]
    );

    let mut sink = CodeSink::new(Endianness::Big);
    sink.set_patcher(machine.reloc_patcher().unwrap());
    Encoder
        .encode(
            &assemble("bne R0, R1, 0").unwrap(),
            &AllocResult::default(),
            &mut sink,
        )
        .unwrap();
    sink.bind_label(forge_ir::Block::new(0));
    assert!(sink.required_label_relaxations().unwrap().is_none());
    let (code, _) = sink.finish().unwrap();
    assert_eq!(code.len(), 13);
    assert_eq!(code[3], 13);
}

#[test]
fn alternative_clobbers_are_visible_before_register_allocation() {
    use forge_codegen::machine::inst::MachineInst;
    let inst = label_sequence100::assemble("bne R0, R1, 0").unwrap();
    assert!(
        inst.clobbers()
            .contains(&forge_ir::RegClobber::all(43, forge_ir::RegClass::GPR(16)))
    );
}

macro_rules! riscv_ranges {
    ($test:ident, $isa:ident) => {
        #[test]
        fn $test() {
            use forge_codegen::$isa::{Encoder, assemble};
            let machine = forge_codegen::$isa::TargetMachine::new();
            for (original, inverse) in [(0, 1), (1, 0), (4, 5), (5, 4), (6, 7), (7, 6)] {
                let mnemonic = ["beq", "bne", "", "", "blt", "bge", "bltu", "bgeu"][original];
                for backward in [false, true] {
                    let mut selected = BTreeSet::new();
                    for round in 0..2 {
                        let mut sink = CodeSink::new(Endianness::Little);
                        sink.set_label_relaxations(selected.clone());
                        sink.set_patcher(machine.reloc_patcher().unwrap());
                        if backward {
                            sink.bind_label(forge_ir::Block::new(0));
                            sink.put_bytes(&[0; 4400]);
                        }
                        let start = sink.offset();
                        let inst = assemble(&format!("{mnemonic} x10, x11, 0")).unwrap();
                        // 数字汇编编码仍是一条原始指令，不由目标标签策略改变。
                        let numeric = Encoder
                            .encode_to_bytes(&inst, &AllocResult::default())
                            .unwrap();
                        assert_eq!(numeric.len(), 4);
                        assert_eq!(
                            (u32::from_le_bytes(numeric.try_into().unwrap()) >> 12) & 7,
                            original as u32
                        );
                        Encoder
                            .encode(&inst, &AllocResult::default(), &mut sink)
                            .unwrap();
                        if !backward {
                            sink.put_bytes(&[0; 4400]);
                            sink.bind_label(forge_ir::Block::new(0));
                        }
                        if let Some(next) = sink.required_label_relaxations().unwrap() {
                            assert_eq!(round, 0);
                            selected = next;
                            continue;
                        }
                        assert_eq!(round, 1);
                        let (code, relocs) = sink.finish().unwrap();
                        assert!(relocs.is_empty());
                        let conditional =
                            u32::from_le_bytes(code[start..start + 4].try_into().unwrap());
                        let jump =
                            u32::from_le_bytes(code[start + 4..start + 8].try_into().unwrap());
                        // 独立按 RISC-V 位布局读真实字节，不用后端解码器充当预期。
                        let b_imm = ((conditional >> 31) << 12)
                            | (((conditional >> 7) & 1) << 11)
                            | (((conditional >> 25) & 63) << 5)
                            | (((conditional >> 8) & 15) << 1);
                        assert_eq!(conditional & 0x7f, 0x63);
                        assert_eq!((conditional >> 12) & 7, inverse);
                        assert_eq!((conditional >> 15) & 31, 10);
                        assert_eq!((conditional >> 20) & 31, 11);
                        assert_eq!(b_imm, 8);
                        assert_eq!(jump & 0xfff, 0x6f); // JAL x0，无链接寄存器副作用。
                        let j_imm = ((jump >> 31) << 20)
                            | (((jump >> 12) & 255) << 12)
                            | (((jump >> 20) & 1) << 11)
                            | (((jump >> 21) & 1023) << 1);
                        let displacement = ((j_imm << 11) as i32) >> 11;
                        assert_eq!(displacement, if backward { -4404 } else { 4404 });
                    }
                }
            }
        }
    };
}

riscv_ranges!(rv32_all_conditions_relax_forward_and_backward, riscv32);
riscv_ranges!(rv64_all_conditions_relax_forward_and_backward, riscv64);

macro_rules! branch_blobs {
    ($test:ident, $isa:ident) => {
        #[test]
        fn $test() {
            use forge_codegen::$isa::{Encoder, assemble};
            let machine = forge_codegen::$isa::TargetMachine::new();
            for (condition, inverse) in [("beq", "bne"), ("bne", "beq"), ("blt", "bge"),
                ("bge", "blt"), ("bltu", "bgeu"), ("bgeu", "bltu")] {
                for backward in [false, true] {
                    let mut selected = BTreeSet::new();
                    let (code, _) = loop {
                        let mut sink = CodeSink::new(Endianness::Little);
                        sink.set_label_relaxations(selected.clone());
                        sink.set_patcher(machine.reloc_patcher().unwrap());
                        let emit = |text: &str, sink: &mut CodeSink| {
                            Encoder.encode(&assemble(text).unwrap(), &AllocResult::default(), sink).unwrap();
                        };
                        if backward {
                            emit("jal x0, 1", &mut sink);
                            sink.bind_label(forge_ir::Block::new(0));
                            emit("addi x10, x0, 1", &mut sink);
                            emit("jalr x0, x1, 0", &mut sink);
                            sink.put_bytes(&[0x13, 0, 0, 0].repeat(1100));
                            sink.bind_label(forge_ir::Block::new(1));
                        }
                        emit(&format!("{condition} x10, x11, 0"), &mut sink);
                        emit("addi x10, x0, 0", &mut sink);
                        emit("jalr x0, x1, 0", &mut sink);
                        if !backward {
                            sink.put_bytes(&[0x13, 0, 0, 0].repeat(1100));
                            sink.bind_label(forge_ir::Block::new(0));
                            emit("addi x10, x0, 1", &mut sink);
                            emit("jalr x0, x1, 0", &mut sink);
                        }
                        if let Some(next) = sink.required_label_relaxations().unwrap() { selected = next; continue; }
                        break sink.finish().unwrap();
                    };
                    assert_eq!(selected, BTreeSet::from([0]));
                    // 环境开关只导出本次生成物，供独立LLVM和QEMU消费者验收；不改变编码。
                    if let Some(directory) = std::env::var_os("FORGE_BRANCH_EVIDENCE") {
                        let directory = std::path::Path::new(&directory);
                        std::fs::create_dir_all(directory).unwrap();
                        let stem = format!("{}-{}-{condition}", stringify!($isa), if backward { "backward" } else { "forward" });
                        std::fs::write(directory.join(format!("{stem}.bin")), code).unwrap();
                        let padding = ".rept 1100\naddi x0, x0, 0\n.endr\n";
                        let mut oracle = String::from(".option norvc\n.option norelax\n.text\n");
                        if backward { oracle.push_str(&format!("jal x0, .Lcondition\n.Ltarget:\naddi x10, x0, 1\njalr x0, x1, 0\n{padding}.Lcondition:\n")); }
                        oracle.push_str(&format!("{inverse} x10, x11, .Lskip\njal x0, .Ltarget\n.Lskip:\naddi x10, x0, 0\njalr x0, x1, 0\n"));
                        if !backward { oracle.push_str(&format!("{padding}.Ltarget:\naddi x10, x0, 1\njalr x0, x1, 0\n")); }
                        std::fs::write(directory.join(format!("{stem}.s")), oracle).unwrap();
                    }
                }
            }
        }
    };
}

branch_blobs!(rv32_callable_branch_blobs, riscv32);
branch_blobs!(rv64_callable_branch_blobs, riscv64);

#[test]
fn riscv_short_range_boundaries_and_long_range_failure_are_exact() {
    use forge_codegen::riscv32::{Encoder, assemble};
    let machine = forge_codegen::riscv32::TargetMachine::new();
    for (distance, backward, relax) in [
        (4092, false, false),
        (4096, false, true),
        (4096, true, false),
        (4100, true, true),
    ] {
        let mut sink = CodeSink::new(Endianness::Little);
        sink.set_patcher(machine.reloc_patcher().unwrap());
        if backward {
            sink.bind_label(forge_ir::Block::new(0));
            sink.put_bytes(&vec![0; distance]);
        }
        Encoder
            .encode(
                &assemble("beq x10, x11, 0").unwrap(),
                &AllocResult::default(),
                &mut sink,
            )
            .unwrap();
        if !backward {
            sink.put_bytes(&vec![0; distance - 4]);
            sink.bind_label(forge_ir::Block::new(0));
        }
        assert_eq!(sink.required_label_relaxations().unwrap().is_some(), relax);
    }
    let mut sink = CodeSink::new(Endianness::Little);
    sink.set_label_relaxations(BTreeSet::from([0]));
    sink.set_patcher(machine.reloc_patcher().unwrap());
    Encoder
        .encode(
            &assemble("beq x10, x11, 0").unwrap(),
            &AllocResult::default(),
            &mut sink,
        )
        .unwrap();
    sink.put_bytes(&vec![0; 1 << 20]);
    sink.bind_label(forge_ir::Block::new(0));
    assert!(sink.required_label_relaxations().unwrap().is_none());
    let error = sink.finish().unwrap_err();
    assert!(
        error.contains("site=4") && error.contains("semantic=\"jal\""),
        "{error}"
    );
}
