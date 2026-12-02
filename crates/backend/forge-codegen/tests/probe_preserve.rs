//! 独立解释小型大端指令集，验证入口实参、链接值、SP 坐标和临时 CFI 恢复。
use forge_codegen::{AllocResult, CodeSink, TargetMachine};
use forge_ir::{Endianness, RegClass};
use forge_isa_runtime::machine::{cfi::CfiOp, stack::StackBase};
use std::collections::BTreeMap;

include!("isa/declarations/probe_preserve.rs");

fn allocation(machine: &target::TargetMachine) -> AllocResult {
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = machine
        .frame_lowering()
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap(),
        )
        .unwrap();
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &forge_codegen::x86::TargetMachine::new(),
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        &forge_abi::Signature::new(vec![], None),
        forge_abi::TyView::ptr(8),
    )
    .unwrap();
    plan.callee_saved.regs.clear();
    plan.hidden.context = Some(forge_abi::RegRef::new(0, 0, RegClass::GPR(32), "A0"));
    plan.hidden.variadic.push(forge_abi::VariadicValue {
        reg: forge_abi::RegRef::new(1, 1, RegClass::GPR(32), "A1"),
        carrier: forge_abi::Carrier::Integer { bits: 8 },
        bytes: vec![0],
    });
    allocation.call_layout = Some(plan);
    allocation
}

#[test]
fn probe_preserves_inputs_and_link_before_the_normal_frame() {
    let machine = target::TargetMachine::new();
    let allocation = allocation(&machine);
    let mut sink = CodeSink::new(Endianness::Big);
    machine
        .frame_lowering()
        .emit_prologue(80, &allocation, &mut sink)
        .unwrap();
    let cfi = sink.take_cfi().unwrap().unwrap();
    let (code, relocs) = sink.finish().unwrap();
    assert_eq!(relocs.len(), 1);
    let original = [101i64, 202, 303, 404, 505, 606, 707, 4096];
    let mut regs = original;
    let mut memory = BTreeMap::new();
    let mut calls = 0;
    let mut call_pc = 0;
    let (words, remainder) = code.as_chunks::<4>();
    assert!(remainder.is_empty());
    for (index, bytes) in words.iter().enumerate() {
        let word = u32::from_be_bytes(*bytes);
        let (dst, src, imm) = (
            ((word >> 8) & 7) as usize,
            ((word >> 11) & 7) as usize,
            ((word >> 16) as u8 as i8) as i64,
        );
        match word & 255 {
            1 => regs[dst] = regs[src] + imm,
            2 => regs[dst] = memory[&(regs[src] + imm)],
            3 => {
                memory.insert(regs[src] + imm, regs[dst]);
            }
            5 => regs[dst] = 0x77,
            6 => regs[dst] = imm,
            7 => {
                calls += 1;
                call_pc = (index + 1) * 4;
                assert_eq!(regs[7], 4096 - 12, "三个入口值共 12 字节，满足 SP % 8 == 4");
                assert_eq!(regs[1], 68, "helper 深度必须扣除临时区");
                regs[0] = -1;
                regs[1] = -2;
                regs[2] = -3;
            }
            opcode => panic!("unexpected opcode {opcode}"),
        }
    }
    assert_eq!(calls, 1);
    assert_eq!(&regs[..3], &original[..3]);
    assert_eq!(regs[7], 4096 - 80);
    assert_eq!(regs[6], 4096);
    assert_eq!(memory[&(4096 - 4)], 303, "正常帧保存的是恢复后的原始链接值");
    let before_call: Vec<_> = cfi
        .rows
        .iter()
        .filter(|(pc, _)| *pc as usize <= call_pc)
        .flat_map(|(_, ops)| ops)
        .collect();
    assert!(before_call.iter().any(|op| matches!(
        op,
        CfiOp::SaveReg {
            register: 900,
            offset: -15,
            ..
        }
    )));
    assert_eq!(
        cfi.rows
            .iter()
            .flat_map(|(_, ops)| ops)
            .filter(|op| matches!(op, CfiOp::RememberState))
            .count(),
        1
    );
    assert_eq!(
        cfi.rows
            .iter()
            .flat_map(|(_, ops)| ops)
            .filter(|op| matches!(op, CfiOp::RestoreState))
            .count(),
        1
    );
    cfi.validate(code.len() as u64).unwrap();
}

#[test]
fn late_probe_encoding_failure_rolls_back_temporary_saves_and_cfi() {
    let machine = target::TargetMachine::new();
    let allocation = allocation(&machine);
    let mut sink = CodeSink::new(Endianness::Big);
    // 临时保存已编码，size 的有符号 8 位立即数随后溢出。
    let error = machine
        .frame_lowering()
        .emit_prologue(256, &allocation, &mut sink)
        .unwrap_err();
    assert!(error.to_string().contains("immediate"), "{error}");
    assert!(sink.bytes().is_empty());
    machine
        .frame_lowering()
        .emit_prologue(80, &allocation, &mut sink)
        .unwrap();
    let mut expected = CodeSink::new(Endianness::Big);
    machine
        .frame_lowering()
        .emit_prologue(80, &allocation, &mut expected)
        .unwrap();
    assert_eq!(sink.take_cfi().unwrap(), expected.take_cfi().unwrap());
    let (bytes, relocs) = sink.finish().unwrap();
    let (expected_bytes, expected_relocs) = expected.finish().unwrap();
    assert_eq!(bytes, expected_bytes);
    assert_eq!(relocs.len(), expected_relocs.len());
    for (actual, expected) in relocs.iter().zip(&expected_relocs) {
        assert_eq!(
            (
                actual.offset,
                actual.kind,
                &actual.reloc,
                &actual.symbol,
                actual.addend
            ),
            (
                expected.offset,
                expected.kind,
                &expected.reloc,
                &expected.symbol,
                expected.addend
            ),
        );
    }
}

/// 在本机执行完整序言与尾声。AL 没有独立 DWARF 列，保存规划须选取 RAX
/// 的完整视图；探测 setup 会覆盖 RAX，不能碰巧依赖 helper 保留低字节。
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn native_probe_preserves_a_narrow_entry_value_with_a_mapped_wide_view() {
    let machine = forge_codegen::x86::TargetMachine::new();
    let frame = machine.frame_lowering();
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = frame
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap().subtract(8),
        )
        .unwrap();
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        &forge_abi::Signature::new(vec![], None),
        forge_abi::TyView::ptr(8),
    )
    .unwrap();
    plan.hidden.variadic.push(forge_abi::VariadicValue {
        reg: forge_abi::RegRef::new(0, 0, RegClass::GPR(8), "AL"),
        carrier: forge_abi::Carrier::Integer { bits: 8 },
        bytes: vec![0],
    });
    allocation.call_layout = Some(plan);
    let mut sink = CodeSink::new(Endianness::Little);
    frame.emit_prologue(8192, &allocation, &mut sink).unwrap();
    frame.emit_epilogue(8192, &allocation, &mut sink).unwrap();
    let cfi = sink.take_cfi().unwrap().unwrap();
    let (code, relocs) = sink.finish().unwrap();
    assert!(cfi.rows.iter().flat_map(|(_, ops)| ops).any(|op| matches!(
        op,
        CfiOp::SaveReg {
            register: 0,
            bytes: 8,
            ..
        }
    )));
    cfi.validate(code.len() as u64).unwrap();
    assert!(relocs.is_empty());
    let memory = forge_isa_runtime::ExecutableMemory::new(&code).unwrap();
    for value in [0u64, 1, 127, 255] {
        let restored: u64;
        // 安全性：内联代码没有外部重定位，完整帧配平 SP 并恢复 RBP；仅访问当前
        // 线程栈，执行内存在调用期存活，所有破坏寄存器均已声明。
        unsafe {
            core::arch::asm!("call {entry}", entry = in(reg) memory.as_ptr(),
                inlateout("rax") value => restored, out("r11") _);
        }
        assert_eq!(restored, value);
    }
}
