//! 用没有整数搬运和整数 scratch 的独立后端验证入口能力，不依赖宿主执行。
use forge_codegen::{AllocResult, CodeSink, TargetFeatures, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass, XReg};
use forge_isa_runtime::SpillSlot;

include!("isa/declarations/entry_receive.rs");

fn allocation(entries: &[(PReg, PReg, RegClass)]) -> AllocResult {
    // 计划仍由公共 ABI 引擎建立；测试只指定这次函数的物理落点。
    let machine = receiver::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = "entry32"
position = "by_class"
int_pool = "int"
stack_align = 4
stack = { slot_bytes = 4, first_offset_slots = 0 }
classify = [{ when = { kind = "scalar" }, do = { direct = { pool = "int" } } }]
fallback = { stack = {} }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml(
            "isa = 'entry_receive32'\nconv = 'entry32'\n[pools]\nint = ['A0', 'A1']\n",
        )
        .unwrap();
    let pointer = forge_abi::TyView::ptr(4);
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "entry32",
        &forge_abi::Signature::new(
            entries
                .iter()
                .enumerate()
                .map(|(i, _)| (format!("a{i}"), pointer.clone()))
                .collect(),
            None,
        ),
        pointer,
    )
    .unwrap();
    let mut result = AllocResult::new();
    for (i, &(source, dest, class)) in entries.iter().enumerate() {
        let forge_abi::Placement::Reg { reg, .. } = &mut plan.args[i].place else {
            panic!("register entry fixture");
        };
        reg.slot = source.num;
        reg.class = source.class;
        plan.args[i].size = u32::from(class.bytes());
        result.param_vregs.push(XReg::new(i as u32, class));
        result.param_bytes.push(class.bytes());
        result.assignments.push(Some(dest));
    }
    result.call_layout = Some(plan);
    result
}

fn emit(allocation: &AllocResult, names: &[&str]) -> Result<Vec<u8>, String> {
    let mut sink = CodeSink::with_target_features(
        Endianness::Little,
        TargetFeatures::from_names(names.iter().copied()).unwrap(),
    );
    sink.put1(0xaa);
    let result = receiver::TargetMachine::new()
        .frame_lowering()
        .emit_prologue(0, allocation, &mut sink);
    match result {
        Ok(()) => Ok(sink.bytes().to_vec()),
        Err(error) => {
            assert_eq!(
                sink.bytes(),
                [0xaa],
                "failed entry must roll back the entire prologue"
            );
            Err(error.to_string())
        }
    }
}

#[test]
fn independent_files_receive_without_integer_moves() {
    for (class, opcode) in [
        (RegClass::FPR(48), 0x10),
        (RegClass::VEC(48), 0x11),
        (RegClass::KReg(16), 0x12),
    ] {
        let alloc = allocation(&[(PReg::new(0, class), PReg::new(1, class), class)]);
        assert_eq!(emit(&alloc, &[]).unwrap(), [0xaa, opcode, 0xc8]);
    }
    // 相同编号的不同文件不允许互相冒充，即便它们都有同宽搬运。
    let alloc = allocation(&[(
        PReg::new(0, RegClass::FPR(48)),
        PReg::new(1, RegClass::VEC(48)),
        RegClass::VEC(48),
    )]);
    assert!(
        emit(&alloc, &[])
            .unwrap_err()
            .contains("no encodable register move")
    );
}

#[test]
fn physical_aliases_and_cross_file_features_preserve_value_width() {
    for (class, first, opcode) in [(RegClass::FPR(24), 40, 0x10), (RegClass::VEC(24), 80, 0x11)] {
        let alloc = allocation(&[(PReg::new(first, class), PReg::new(first + 1, class), class)]);
        assert_eq!(emit(&alloc, &[]).unwrap(), [0xaa, opcode, 0xc8]);
    }
    let alloc = allocation(&[(
        PReg::new(0, RegClass::GPR(32)),
        PReg::new(41, RegClass::FPR(24)),
        RegClass::FPR(24),
    )]);
    assert!(emit(&alloc, &[]).is_err());
    assert_eq!(emit(&alloc, &["cross"]).unwrap(), [0xaa, 0x13, 0xc8]);
    // 24 位对象驻留 48 位虚拟池，不能请求 48 位跨文件搬运。
    let mut wide_pool = allocation(&[(
        PReg::new(0, RegClass::GPR(32)),
        PReg::new(1, RegClass::FPR(48)),
        RegClass::FPR(48),
    )]);
    wide_pool.param_bytes = vec![3];
    assert_eq!(emit(&wide_pool, &["cross"]).unwrap(), [0xaa, 0x13, 0xc8]);
    for bytes in [0, u16::MAX] {
        wide_pool.param_bytes = vec![bytes];
        assert!(emit(&wide_pool, &["cross"]).unwrap_err().contains("width"));
    }
}

#[test]
fn spill_scratch_preserves_hidden_inputs() {
    let mut alloc = spilled(PReg::new(40, RegClass::FPR(24)));
    let plan = alloc.call_layout.as_mut().unwrap();
    let mut hidden = plan.args[0].place.as_reg().unwrap().clone();
    hidden.slot = 42;
    plan.hidden.sret = Some(forge_abi::PointerLoc::Reg(hidden));
    assert_eq!(
        emit(&alloc, &["fast.spill"]).unwrap(),
        [0xaa, 0x10, 0xd8, 0x21, 0x1b]
    );
}

fn spilled(source: PReg) -> AllocResult {
    let mut alloc = allocation(&[(source, PReg::new(41, RegClass::FPR(24)), RegClass::FPR(24))]);
    // 保留最终寄存器，模拟 spill 后被 reload 的参数；入口仍必须写权威槽。
    alloc.insert_spill(alloc.param_vregs[0], SpillSlot { offset: 0, size: 6 });
    alloc
}

#[test]
fn indirect_load_selects_the_declared_independent_file() {
    let mut alloc = allocation(&[(
        PReg::new(0, RegClass::GPR(32)),
        PReg::new(81, RegClass::VEC(24)),
        RegClass::VEC(24),
    )]);
    let plan = alloc.call_layout.as_mut().unwrap();
    plan.args[0].place = forge_abi::Placement::Indirect {
        pointer: forge_abi::PointerLoc::Reg(plan.args[0].place.as_reg().unwrap().clone()),
        copy_offset: None,
    };
    assert_eq!(emit(&alloc, &[]).unwrap(), [0xaa, 0x30, 0x08]);
    // 同号 FPR48 不共享 VEC48 的文件，不能借用向量加载。
    alloc.assignments[0] = Some(PReg::new(1, RegClass::FPR(48)));
    assert!(emit(&alloc, &[]).unwrap_err().contains("精确宽度"));
}

#[test]
fn spilled_cross_file_narrow_value_does_not_use_pool_width() {
    let mut alloc = spilled(PReg::new(0, RegClass::GPR(32)));
    alloc.param_vregs[0] = XReg::new(0, RegClass::FPR(48));
    assert_eq!(
        emit(&alloc, &["cross"]).unwrap(),
        [0xaa, 0x13, 0xd8, 0x21, 0x1b]
    );
}

#[test]
fn spilled_float_stores_directly_without_integer_scratch() {
    let alloc = spilled(PReg::new(41, RegClass::FPR(24)));
    assert_eq!(emit(&alloc, &[]).unwrap(), [0xaa, 0x21, 0x0b]);
}

#[test]
fn spill_retries_scratch_transactionally_and_obeys_slot_capacity() {
    let alloc = spilled(PReg::new(40, RegClass::FPR(24)));
    // F0 没有访存编码。F2 的 store 需要扩展；失败不能留下 F2 的 move。
    assert_eq!(emit(&alloc, &[]).unwrap(), [0xaa, 0x10, 0xd8, 0x21, 0x1b]);
    assert_eq!(
        emit(&alloc, &["fast.spill"]).unwrap(),
        [0xaa, 0x10, 0xd0, 0x23, 0x13]
    );
    let mut too_small = alloc;
    too_small.spill_slots[0].as_mut().unwrap().size = 3;
    assert!(emit(&too_small, &["fast.spill"]).is_err());
}

#[test]
fn spill_scratch_preserves_later_parameter_aliases() {
    let mut alloc = allocation(&[
        (
            PReg::new(40, RegClass::FPR(24)),
            PReg::new(41, RegClass::FPR(24)),
            RegClass::FPR(24),
        ),
        (
            PReg::new(42, RegClass::FPR(24)),
            PReg::new(41, RegClass::FPR(24)),
            RegClass::FPR(24),
        ),
    ]);
    alloc.insert_spill(alloc.param_vregs[0], SpillSlot { offset: 0, size: 6 });
    // 即使扩展开启，也不能用 F2 覆盖后续来源 H2；F3 接收写槽后才收 H2。
    assert_eq!(
        emit(&alloc, &["fast.spill"]).unwrap(),
        [0xaa, 0x10, 0xd8, 0x21, 0x1b, 0x10, 0xca]
    );
}

#[test]
fn spill_waits_for_later_source_to_be_saved_before_reusing_it() {
    let mut alloc = allocation(&[
        (
            PReg::new(0, RegClass::GPR(32)),
            PReg::new(41, RegClass::FPR(24)),
            RegClass::FPR(24),
        ),
        (
            PReg::new(43, RegClass::FPR(24)),
            PReg::new(41, RegClass::FPR(24)),
            RegClass::FPR(24),
        ),
    ]);
    alloc.insert_spill(alloc.param_vregs[0], SpillSlot { offset: 0, size: 6 });
    alloc.insert_spill(alloc.param_vregs[1], SpillSlot { offset: 6, size: 6 });
    let plan = alloc.call_layout.as_mut().unwrap();
    let mut hidden = plan.args[1].place.as_reg().unwrap().clone();
    hidden.slot = 42;
    plan.hidden.context = Some(hidden);
    let bytes = emit(&alloc, &["cross", "fast.spill"]).unwrap();
    // H2 是隐藏活值，H3 起初也是入口活值。必须先直接保存第二个参数，
    // 才能用已释放的 F3 接收首参数；不能通过覆盖 H2/H3 打破依赖。
    assert_eq!(&bytes[..2], &[0xaa, 0x21]);
    let moves = bytes
        .windows(2)
        .filter(|bytes| *bytes == [0x13, 0xd8])
        .count();
    assert_eq!(moves, 1);
}

#[test]
fn spill_can_borrow_uninitialized_home_but_preserves_its_source() {
    let mut alloc = allocation(&[
        (
            PReg::new(0, RegClass::GPR(32)),
            PReg::new(41, RegClass::FPR(24)),
            RegClass::FPR(24),
        ),
        (
            PReg::new(40, RegClass::FPR(24)),
            PReg::new(41, RegClass::FPR(24)),
            RegClass::FPR(24),
        ),
    ]);
    alloc.insert_spill(alloc.param_vregs[0], SpillSlot { offset: 0, size: 6 });
    let plan = alloc.call_layout.as_mut().unwrap();
    let mut hidden = plan.args[1].place.as_reg().unwrap().clone();
    hidden.slot = 42;
    plan.hidden.sret = Some(forge_abi::PointerLoc::Reg(hidden.clone()));
    hidden.slot = 43;
    plan.hidden.context = Some(hidden);
    // 两个 scratch 都受保护；F1 的最终值尚未写入，可以借用保存后再从 F0 初始化。
    assert_eq!(
        emit(&alloc, &["cross"]).unwrap(),
        [0xaa, 0x13, 0xc8, 0x21, 0x0b, 0x10, 0xc8]
    );
}
