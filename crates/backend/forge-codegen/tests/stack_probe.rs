//! 独立字节期望验证栈探测的命名重定位，地址宽度与指令字段宽度各自取目标声明。
use forge_codegen::{AllocResult, CodeSink, RelocKind, SymbolRef, TargetMachine};
use forge_ir::Endianness;
include!("isa/declarations/stack_probe.rs");

#[test]
fn inline_narrow_big_endian_branches_preserve_instruction_fields() {
    let machine = inline16::TargetMachine::new();
    let mut sink = CodeSink::new(Endianness::Big);
    // 与编译器的发射环境相同：目标重定位器将位移写回标签位段，保留操作码。
    sink.set_patcher(machine.reloc_patcher().unwrap());
    machine
        .frame_lowering()
        .emit_prologue(33, &AllocResult::new(), &mut sink)
        .unwrap();
    let (code, relocs) = sink.finish().unwrap();
    assert!(relocs.is_empty());
    assert_eq!(
        code,
        [
            2, 64, 0, 33, 90, 5, 48, 0, 0, 17, 6, 0, 0, 0, 34, 7, 0, 0, 10, 51, 7, 0, 255, 246, 51,
            6, 0, 0, 0, 34,
        ]
    );
}

#[test]
fn failed_probe_size_encoding_leaves_no_bytes_or_relocation() {
    let machine = probe16::TargetMachine::new();
    let frame = machine.frame_lowering();
    let mut sink = CodeSink::new(Endianness::Big);
    sink.put_bytes(&[0xaa, 0xbb, 0xcc]);
    // 完整深度也受目标地址宽度限制；分片表达式不能悄悄截掉高位。
    assert!(
        frame
            .emit_prologue(65536, &AllocResult::new(), &mut sink)
            .is_err()
    );
    assert_eq!(sink.bytes(), [0xaa, 0xbb, 0xcc]);
    frame
        .emit_prologue(33, &AllocResult::new(), &mut sink)
        .unwrap();
    let (code, relocs) = sink.finish().unwrap();
    assert_eq!(code.len(), 18);
    assert_eq!(relocs.len(), 1);
    assert_eq!(relocs[0].offset, 3, "成功重试的重定位保持函数绝对位置");
}

#[test]
fn narrow_big_endian_probe_preserves_opcode_and_addend() {
    let machine = probe16::TargetMachine::new();
    for size in [32, 33, 255] {
        let mut sink = CodeSink::new(Endianness::Big);
        machine
            .frame_lowering()
            .emit_prologue(size, &AllocResult::new(), &mut sink)
            .unwrap();
        if size == 32 {
            assert!(sink.bytes().is_empty());
            continue;
        }
        let (mut code, relocs) = sink.finish().unwrap();
        assert_eq!(relocs.len(), 1);
        let r = &relocs[0];
        assert_eq!(
            (r.offset, r.kind, r.reloc.as_str(), r.addend),
            (0, RelocKind::absolute(5), "probe_address", 7)
        );
        assert_eq!(r.symbol, SymbolRef::Runtime("external_probe".into()));
        let expected = [1, 0, 0, 0, 165, 2, 64, 0, size as u8, 90, 3, 0, 0, 0, 195];
        assert_eq!(code, expected);
        forge_codegen::machine::reloc_patcher::apply_relocation(
            &mut code,
            r,
            0x1234,
            0,
            machine.reloc_patcher().as_deref(),
        )
        .unwrap();
        let mut linked = expected;
        linked[2] = 0x12;
        linked[3] = 0x3b;
        assert_eq!(code, linked);
    }
}

#[test]
fn inline_probe_resolves_local_branches_without_platform_symbols() {
    let machine = forge_codegen::x86::TargetMachine::new();
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = machine
        .frame_lowering()
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            forge_isa_runtime::machine::stack::StackBase::aligned(16)
                .unwrap()
                .subtract(8),
        )
        .unwrap();
    let mut sink = CodeSink::new(Endianness::Little);
    machine
        .frame_lowering()
        .emit_prologue(8192, &allocation, &mut sink)
        .unwrap();
    let (code, relocs) = sink.finish().unwrap();
    assert!(relocs.is_empty());
    assert_eq!(&code[..2], &[0x48, 0xb8]);
    assert_eq!(
        u64::from_le_bytes(code[2..10].try_into().unwrap()),
        8200,
        "固定保存区也在调用前 SP 下方，必须计入探测深度"
    );
    // 逐条独立字节期望覆盖真实逐页循环和最后的单字节读取；分支已在函数内解出。
    assert_eq!(
        &code[10..54],
        &[
            0x4c, 0x8b, 0xdc, 0x48, 0x81, 0xf8, 0x00, 0x10, 0x00, 0x00, 0x0f, 0x86, 0x16, 0x00,
            0x00, 0x00, 0x49, 0x81, 0xeb, 0x00, 0x10, 0x00, 0x00, 0x41, 0x3a, 0x03, 0x48, 0x81,
            0xe8, 0x00, 0x10, 0x00, 0x00, 0xe9, 0xdd, 0xff, 0xff, 0xff, 0x49, 0x29, 0xc3, 0x41,
            0x3a, 0x03,
        ]
    );
}

fn plan() -> forge_abi::AbiPlan {
    // 使用现有计划构造器获取结构，再以测试目标的物理视图替换活跃位置。
    forge_codegen::pipeline::abi_target::plan_for_signature(
        &forge_codegen::x86::TargetMachine::new(),
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        &forge_abi::Signature::new(vec![], None),
        forge_abi::TyView::ptr(8),
    )
    .unwrap()
}

#[test]
fn split_size_and_explicit_non_power_of_two_call_alignment() {
    let machine = split::TargetMachine::new();
    let mut allocation = AllocResult::new();
    let mut layout = plan();
    layout.callee_saved.regs.clear();
    layout.stack.align = 12;
    allocation.call_layout = Some(layout);
    let mut sink = CodeSink::new(Endianness::Big);
    machine
        .frame_lowering()
        .emit_prologue(0x1234, &allocation, &mut sink)
        .unwrap();
    let (code, relocs) = sink.finish().unwrap();
    assert_eq!(
        code,
        [
            1, 0, 0, 0, 165, 5, 64, 0, 0x12, 17, 6, 64, 0, 0x34, 34, 3, 0, 0, 0, 195
        ]
    );
    assert_eq!(relocs.len(), 1);
    allocation.call_layout.as_mut().unwrap().stack.align = 8;
    let mut sink = CodeSink::new(Endianness::Big);
    let error = machine
        .frame_lowering()
        .emit_prologue(0x1234, &allocation, &mut sink)
        .unwrap_err();
    assert!(error.to_string().contains("alignment"), "{error}");
    assert!(sink.bytes().is_empty());
}

#[test]
fn probe_rejects_live_hidden_inputs_before_emission_but_allows_small_frames() {
    let machine = probe16::TargetMachine::new();
    for index in [0, 1] {
        let mut allocation = AllocResult::new();
        let mut layout = plan();
        layout.callee_saved.regs.clear();
        layout.hidden.context = Some(forge_abi::RegRef::new(
            index,
            index,
            forge_ir::RegClass::GPR(16),
            "entry",
        ));
        allocation.call_layout = Some(layout);
        let mut sink = CodeSink::new(Endianness::Big);
        machine
            .frame_lowering()
            .emit_prologue(32, &allocation, &mut sink)
            .unwrap();
        let error = machine
            .frame_lowering()
            .emit_prologue(33, &allocation, &mut sink)
            .unwrap_err();
        assert!(
            error.to_string().contains("no complete SP transfer"),
            "{error}"
        );
        assert!(sink.bytes().is_empty());
        assert!(sink.finish().unwrap().1.is_empty());
    }
}

#[test]
fn narrow_writes_protect_high_aliases_but_return_values_are_not_entry_values() {
    let machine = alias::TargetMachine::new();
    let mut allocation = AllocResult::new();
    let mut layout = plan();
    layout.callee_saved.regs.clear();
    layout.ret = forge_abi::plan::RetLoc::Reg {
        reg: forge_abi::RegRef::new(0, 0, forge_ir::RegClass::GPR(16), "result"),
    };
    allocation.call_layout = Some(layout);
    let mut sink = CodeSink::new(Endianness::Big);
    machine
        .frame_lowering()
        .emit_prologue(33, &allocation, &mut sink)
        .unwrap();
    allocation
        .call_layout
        .as_mut()
        .unwrap()
        .hidden
        .variadic
        .push(forge_abi::VariadicValue {
            reg: forge_abi::RegRef::new(41, 41, forge_ir::RegClass::VEC(16), "High"),
            carrier: forge_abi::Carrier::Vector { bits: 16 },
            bytes: vec![0; 2],
        });
    let before = sink.bytes().to_vec();
    let error = machine
        .frame_lowering()
        .emit_prologue(33, &allocation, &mut sink)
        .unwrap_err();
    assert!(
        error.to_string().contains("no complete SP transfer"),
        "{error}"
    );
    assert_eq!(sink.bytes(), before);
}

#[test]
fn external_saves_can_cross_the_probe_threshold_without_a_large_local_frame() {
    use forge_ir::{PReg, RegClass};
    use forge_isa_runtime::machine::{saved_registers::SavedRegisters, stack::StackBase};
    let machine = forge_codegen::x86::TargetMachine::new();
    let frame = machine.frame_lowering();
    let topology = machine.reg_info().register_topology();
    let mut allocation = AllocResult::new();
    // 变参前缀 7、对齐填充与 FP 固定保存一起占 24 字节；RBX 再占 8 字节。
    allocation.fixed_saved_registers = frame
        .fixed_save_layout(&topology, 7, StackBase::aligned(16).unwrap().subtract(8))
        .unwrap();
    allocation.saved_registers = SavedRegisters::layout(
        [PReg::new(3, RegClass::GPR(64))],
        &topology,
        0,
        StackBase::aligned(16).unwrap(),
        |r| frame.saved_register_alignment(r),
    )
    .unwrap();
    let external = allocation.fixed_saved_registers.depth() + allocation.saved_registers.depth();
    for total in [4096, 4097] {
        let mut sink = CodeSink::new(Endianness::Little);
        frame
            .emit_prologue(total - external, &allocation, &mut sink)
            .unwrap();
        let (code, relocs) = sink.finish().unwrap();
        assert!(relocs.is_empty());
        if total > 4096 {
            assert_eq!(
                u64::from_le_bytes(code[2..10].try_into().unwrap()),
                u64::from(total)
            );
        }
    }
}

/// 执行真实发射的完整序言与尾声，用最终探测寄存器独立核对精确坐标。
/// 编译产物自行配平 SP，仅读取当前线程栈，没有宿主辅助符号。
#[cfg(target_arch = "x86_64")]
#[test]
fn inline_probe_ends_at_the_exact_requested_address() {
    use forge_isa_runtime::{ExecutableMemory, machine::stack::StackBase};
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
    for depth in [4097u32, 8192, 8193, 16385] {
        let size = depth - allocation.fixed_saved_registers.depth();
        let mut sink = CodeSink::new(Endianness::Little);
        frame.emit_prologue(size, &allocation, &mut sink).unwrap();
        frame.emit_epilogue(size, &allocation, &mut sink).unwrap();
        let (code, relocs) = sink.finish().unwrap();
        assert!(relocs.is_empty());
        let memory = ExecutableMemory::new(&code).unwrap();
        let (actual, expected): (usize, usize);
        // 安全性：完整机器帧恢复入口 SP 和 RBP；栈读取范围位于当前线程，
        // 调用的返回地址另计八字节，汇编声明所有实际破坏的寄存器。
        unsafe {
            core::arch::asm!(
                "mov r10, rsp", "call {entry}", "sub r10, rcx", "sub r10, 8",
                entry = in(reg) memory.as_ptr(), in("rcx") u64::from(depth),
                out("rax") _, out("r11") actual, out("r10") expected,
            );
        }
        assert_eq!(actual, expected, "depth {depth}");
    }
}
