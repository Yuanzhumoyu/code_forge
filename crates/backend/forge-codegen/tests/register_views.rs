//! 比较实际编译的外部后端与 CLI 静态视图，防止两个消费者各维护一套编号。
use forge_abi::{AbiBinding, AbiTarget, TyView};
use forge_codegen::TargetMachine;
use forge_codegen::pipeline::abi_target::MachineAbiTarget;
use forge_ir::{PReg, RegClass};
use std::sync::Arc;

include!("isa/declarations/register_views.rs");

#[test]
fn wide_physical_capacity_reaches_abi_and_real_entry_without_byte_truncation() {
    use forge_codegen::{AllocResult, CodeSink};
    use forge_ir::{Endianness, XReg};
    let machine = capacity16::TargetMachine::new();
    compare(&machine, "tests/isa/register_capacity16.toml", 2);
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml(
        "name='capacity'\nstack_align=2\nstack={slot_bytes=2}\nclassify=[{when={kind='int'},do={direct={pool='input',mapping='vector'}}}]\nret_classify=[{when={kind='int'},do={direct={pool='output',mapping='vector'}}}]\n",
    ).unwrap();
    registry
        .insert_binding_toml(
            "isa='demo16'\nconv='capacity'\n[pools]\ninput=['W0']\noutput=['W1']\n",
        )
        .unwrap();
    let signature = forge_abi::Signature::new(
        vec![("wide".into(), TyView::int(512, 1))],
        Some(TyView::int(512, 1)),
    );
    let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "capacity",
        &signature,
        TyView::ptr(2),
    )
    .unwrap();
    assert_eq!(plan.args[0].parts, plan.ret_parts[0]);
    assert_eq!(plan.args[0].parts[0].size, 512);
    assert_eq!(plan.args[0].parts[0].carrier.bits(), 4096);
    let mut alloc = AllocResult::new();
    alloc.param_vregs = vec![XReg::new(0, RegClass::VEC(4096))];
    alloc.param_bytes = vec![512];
    alloc.assignments = vec![Some(PReg::new(41, RegClass::VEC(4096)))];
    alloc.call_layout = Some(plan);
    let mut sink = CodeSink::new(Endianness::Little);
    machine
        .frame_lowering()
        .emit_prologue(0, &alloc, &mut sink)
        .unwrap();
    assert_eq!(sink.bytes(), [0x60, 0x01, 0, 0]);

    // 位数上限仍以完整物理视图表达，65535 位只容纳 8191 个完整对象字节。
    let target = MachineAbiTarget::new(&machine, TyView::ptr(2));
    assert_eq!(
        target.reg_class(target.reg_index("M0").unwrap()).bits(),
        u16::MAX
    );
    let mut binding = registry.binding("demo16", "capacity").unwrap().clone();
    binding.pools.insert(
        "input".into(),
        vec![forge_abi::binding::RegSelector::Name("M0".into())],
    );
    binding.pools.insert(
        "output".into(),
        vec![forge_abi::binding::RegSelector::Name("M1".into())],
    );
    registry.insert_binding(binding).unwrap();
    let signature = forge_abi::Signature::new(
        vec![("wide".into(), TyView::int(8191, 1))],
        Some(TyView::int(8191, 1)),
    );
    let plan = registry.plan(&target, "capacity", &signature).unwrap();
    assert_eq!(plan.args[0].parts[0].size, 8191);
    assert_eq!(plan.args[0].parts[0].carrier.bits(), 65528);
    let too_wide = forge_abi::Signature::new(vec![("wide".into(), TyView::int(8192, 1))], None);
    assert!(registry.plan(&target, "capacity", &too_wide).is_err());
}

fn compare<M: TargetMachine>(machine: &M, file: &str, bytes: u32) {
    let target = MachineAbiTarget::new(machine, TyView::ptr(bytes));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    let view = forge_isa_dsl::abi_view::inspect(&path).unwrap();
    assert_eq!(target.reg_count() as usize, view.regs.len());
    let topology = machine.reg_info().register_topology();
    for entry in &view.storage {
        let physical = PReg::new(entry.slot, RegClass::from_name(&entry.class).unwrap());
        let storage = topology.require(physical);
        assert_eq!(storage.value.resource, entry.resource);
        assert_eq!([storage.value.start, storage.value.end], entry.value);
        assert_eq!([storage.write.start, storage.write.end], entry.write);
    }
    for entry in &view.regs {
        assert_eq!(target.reg_index(&entry.name), Some(entry.index));
        assert_eq!(
            target.reg_name(entry.index).as_deref(),
            Some(entry.name.as_str())
        );
        assert_eq!(target.reg_slot(entry.index), entry.slot);
        assert_eq!(
            target.reg_class(entry.index),
            RegClass::from_name(&entry.class).unwrap()
        );
        assert_eq!(target.pinned(entry.index), entry.pinned);
        assert_eq!(
            target.allocatable().contains(&entry.index),
            entry.allocatable
        );
    }
    let expected: Vec<_> = view
        .allocations
        .iter()
        .map(|(class, slot)| PReg::new(*slot, RegClass::from_name(class).unwrap()))
        .collect();
    assert_eq!(target.allocatable_views(), expected);
    assert_eq!(target.spill_scratch(), view.scratch);
    assert_eq!(target.link_reg(), view.link);
    for (alias, index) in &view.names {
        assert_eq!(target.reg_index(alias), Some(*index), "{alias}");
    }
}

#[test]
fn external_views_reach_real_abi_binding_with_exact_widths_and_sparse_slots() {
    let machine = external_views::TargetMachine::new();
    compare(&machine, "tests/isa/register_views.toml", 4);
    let target = MachineAbiTarget::new(&machine, TyView::ptr(4));
    let binding: AbiBinding = forge_abi::binding::AbiBinding::from_toml(
        r#"
isa = "cfi32"
conv = "custom"
[pools]
custom = ["B0", "H0", "float_arg", "V1", "M1"]
"#,
    )
    .unwrap();
    let regs = binding.resolve_pool("custom", &target).unwrap();
    let expected = [
        (RegClass::FPR(8), 41),
        (RegClass::FPR(16), 41),
        (RegClass::FPR(32), 41),
        (RegClass::VEC(256), 74),
        (RegClass::KReg(8), 98),
    ];
    for (reg, (class, slot)) in regs.iter().zip(expected) {
        assert_eq!((reg.class, reg.slot), (class, slot));
        assert_ne!(reg.index, slot);
    }
    // alloc_count 限制长期值分配，显式 ABI 绑定仍能使用池中该位置。
    let f1 = target.reg_index("F1").unwrap();
    assert!(!target.pinned(f1));
    assert!(!target.allocatable().contains(&f1));
    assert!(!target.pinned(target.reg_index("F0").unwrap()));
    assert!(target.pinned(target.reg_index("A3").unwrap()));
    let scratch = target.reg_index("A4").unwrap();
    assert!(!target.pinned(scratch));
    assert!(!target.allocatable().contains(&scratch));
    // 8 位对象依次使用 scratch、超出 alloc_count 的浮点视图、向量与掩码。
    // 这些是调用边界显式位置，不能因分配器策略而被跳过或按文件白名单拒绝。
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules(forge_abi::AbiRules::from_toml(
        "name = 'roles'\nclassify = [{ when = { kind = 'int' }, do = { direct = { pool = 'input' } } }]",
    ).unwrap()).unwrap();
    registry
        .insert_binding(
            AbiBinding::from_toml(
                "isa = 'cfi32'\nconv = 'roles'\n[pools]\ninput = ['A4', 'F1', 'V1', 'M1']",
            )
            .unwrap(),
        )
        .unwrap();
    let signature = forge_abi::Signature::new(
        (0..4)
            .map(|i| (format!("arg{i}"), TyView::int(1, 1)))
            .collect(),
        None,
    );
    let plan = registry.plan(&target, "roles", &signature).unwrap();
    assert_eq!(
        plan.args
            .iter()
            .flat_map(|a| a.place.reg_refs())
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["A4", "F1", "V1", "M1"],
    );
    assert_eq!(
        target.reg_name(target.link_reg().unwrap()).as_deref(),
        Some("A2")
    );
}

#[test]
fn narrow_machines_and_shipped_backends_share_the_same_projection() {
    compare(&narrow8::TargetMachine::new(), "tests/isa/demo8.toml", 1);
    compare(&narrow16::TargetMachine::new(), "tests/isa/demo16.toml", 2);
    compare(
        &forge_codegen::arch::x86::TargetMachine::new(),
        "../../../isa/x86.toml",
        8,
    );
    compare(
        &forge_codegen::arch::arm64::TargetMachine::new(),
        "../../../isa/arm64.toml",
        8,
    );
    compare(
        &forge_codegen::arch::riscv64::TargetMachine::new(),
        "../../../isa/riscv64.toml",
        8,
    );
    compare(
        &forge_codegen::arch::riscv32::TargetMachine::new(),
        "../../../isa/riscv32.toml",
        4,
    );
}

#[test]
fn external_files_reach_the_allocator_without_builtin_registration() {
    use forge_codegen::machine::inst::DummyInst;
    use forge_codegen::machine::lowering::OperandBind;
    use forge_codegen::pipeline::alloc_config::{ClassConfig, RegAllocConfig};
    use forge_codegen::pipeline::regalloc_bt::BacktrackingAllocator;
    use forge_ir::{Block, FrameAccess, PhysReg, XReg};
    let machine = external_views::TargetMachine::new();
    let ri = machine.reg_info();
    let config = RegAllocConfig {
        topology: Arc::new(ri.register_topology()),
        diagnostics: Default::default(),
        classes: Arc::new(
            ri.register_classes()
                .into_iter()
                .map(|c| {
                    (
                        c.reg_class,
                        ClassConfig {
                            allocatable: c.allocatable,
                            spill: machine.frame_lowering().spill_layout(c.reg_class).unwrap(),
                        },
                    )
                })
                .collect(),
        ),
        sp_reg: match ri.sp_reg() {
            FrameAccess::Register(r) => Some(PReg::new(r.to_index(), r.class())),
            _ => None,
        },
        fp_reg: ri.fp_reg().map(|r| PReg::new(r.to_index(), r.class())),
        callee_saved: vec![],
        is_leaf: false,
        scratch_regs: Arc::new(ri.scratch_regs()),
        protected_regs: Default::default(),
        param_xregs: vec![],
        param_reg_count: 0,
        entry_arg_srcs: vec![],
        param_entry_srcs: vec![],
        ranked_candidates: Default::default(),
        fast_mode: false,
    };
    let classes = [RegClass::FPR(32), RegClass::VEC(256), RegClass::KReg(8)];
    let values: Vec<_> = classes
        .into_iter()
        .enumerate()
        .map(|(i, c)| XReg::new(i as u32, c))
        .collect();
    let mut code = forge_codegen::VCode::new();
    let block = code.create_block(Block::new(0));
    code.switch_to_block(block);
    code.push_inst(DummyInst { id: 0 });
    code.push_inst(DummyInst { id: 1 });
    let operands = vec![
        values
            .iter()
            .enumerate()
            .map(|(i, v)| OperandBind::def(*v, i as u8))
            .collect(),
        values
            .iter()
            .enumerate()
            .map(|(i, v)| OperandBind::use_(*v, i as u8))
            .collect(),
    ];
    let result = BacktrackingAllocator::new()
        .allocate(&code, &config, &operands, &[])
        .unwrap();
    for (value, slot) in values.iter().copied().zip([41, 74, 98]) {
        assert_eq!(result.preg(value), Some(PReg::new(slot, value.class())));
    }
    // 同一个外部后端故意耗尽掩码文件，分配器须消费其一字节模板布局，
    // 不能因主 GPR 是 32 位而把槽扩大到四字节或把区域补到 16 字节。
    let mut pressure = config.clone();
    // 配置里的类表与 scratch 池是跨函数共享的 Arc；这里复制内容后再改，
    // 不能就地 `get_mut`/`push`（那会让其它请求看到被改过的共享配置）。
    let mut classes = (*pressure.classes).clone();
    classes
        .get_mut(&RegClass::KReg(8))
        .unwrap()
        .allocatable
        .clear();
    pressure.classes = Arc::new(classes);
    let mut scratch_regs = (*pressure.scratch_regs).clone();
    scratch_regs.push(PReg::new(98, RegClass::KReg(8)));
    pressure.scratch_regs = Arc::new(scratch_regs);
    // 候选顺序缓存按 `(类, callee-saved 集合)` 复用——它假定类表不变。这里
    // 故意抽空了 KReg(8) 的可分配表，必须换一份空缓存，否则会命中前一次分配
    // 缓存的候选顺序，继续把 value 2 放进已排空的类（测试要测的是溢出路径）。
    pressure.ranked_candidates = Default::default();
    let spilled = BacktrackingAllocator::new()
        .allocate(&code, &pressure, &operands, &[])
        .unwrap();
    assert_eq!(spilled.spill_slot(values[2]).size, 1);
    assert_eq!(spilled.frame_info.spill_area_size, 1);
    assert_eq!(spilled.frame_info.spill_area_align, 1);
    // 编码构造也必须保留稀疏号，并消费显式值视图的来源。
    let encoded =
        external_views::Reg::try_from(forge_ir::RegRef::new(RegClass::FPR(32), 41)).unwrap();
    assert_eq!(encoded, external_views::Reg::F0);
    let narrow = external_views::Reg::try_from(forge_ir::RegRef::new(RegClass::GPR(8), 0)).unwrap();
    assert_eq!(narrow, external_views::Reg::A0);
}

#[test]
fn frame_transfers_use_declared_files_and_translate_encoding_views() {
    let machine = external_views::TargetMachine::new();
    let frame = machine.frame_lowering();
    use forge_codegen::machine::frame::SpillLayout;
    for (class, expected) in [
        (RegClass::GPR(8), SpillLayout { size: 4, align: 1 }),
        (RegClass::FPR(8), SpillLayout { size: 4, align: 1 }),
        (
            RegClass::VEC(256),
            SpillLayout {
                size: 32,
                align: 16,
            },
        ),
        (RegClass::KReg(8), SpillLayout { size: 1, align: 1 }),
    ] {
        assert_eq!(frame.spill_layout(class).unwrap(), Some(expected));
    }
    assert_eq!(frame.spill_layout(RegClass::FPR(64)).unwrap(), None);
    // 编码字段不是分配号；不同物理文件分别使用自己的指令和坐标。
    for (reg, width, opcode, encoded, base, from_sp) in [
        (PReg::new(41, RegClass::FPR(32)), 4, 6, 201, 6, false),
        // 池视图只有一字节，显式搬运要求四字节；实际同源宽视图仍使用编码201。
        (PReg::new(41, RegClass::FPR(8)), 4, 6, 201, 6, false),
        (PReg::new(74, RegClass::VEC(256)), 32, 8, 74, 7, true),
        (PReg::new(98, RegClass::KReg(8)), 1, 10, 98, 6, false),
    ] {
        let address = if from_sp {
            forge_isa_runtime::machine::frame::FrameAddress::from_sp(12)
        } else {
            forge_isa_runtime::machine::frame::FrameAddress::from_fp(12)
        };
        let expected = opcode | (encoded << 8) | (base << 16) | (12 << 19);
        let mut sink = forge_codegen::CodeSink::new(forge_ir::Endianness::Big);
        frame
            .emit_spill_store(reg, address, width, &mut sink)
            .unwrap();
        assert_eq!(
            u32::from_be_bytes(sink.bytes().try_into().unwrap()),
            expected
        );
        let mut sink = forge_codegen::CodeSink::new(forge_ir::Endianness::Big);
        frame
            .emit_spill_load(reg, address, width, &mut sink)
            .unwrap();
        assert_eq!(
            u32::from_be_bytes(sink.bytes().try_into().unwrap()),
            expected - 1
        );
    }
    assert_eq!(
        frame
            .saved_register_alignment(PReg::new(74, RegClass::VEC(256)))
            .unwrap(),
        16
    );
    // 窄值允许使用私有槽的四字节模板，ABI 的一字节保存义务不允许扩大。
    let mut sink = forge_codegen::CodeSink::new(forge_ir::Endianness::Big);
    frame
        .emit_spill_store(
            PReg::new(41, RegClass::FPR(8)),
            forge_isa_runtime::machine::frame::FrameAddress::from_fp(0),
            1,
            &mut sink,
        )
        .unwrap();
    assert!(
        frame
            .saved_register_alignment(PReg::new(41, RegClass::FPR(8)))
            .is_err()
    );
    assert!(
        frame
            .emit_spill_load(
                PReg::new(74, RegClass::FPR(32)),
                forge_isa_runtime::machine::frame::FrameAddress::from_fp(0),
                4,
                &mut sink
            )
            .is_err()
    );
    // 没有同源宽模板时不能借其它物理文件或把一字节掩码伪装成四字节值。
    assert!(
        frame
            .emit_spill_store(
                PReg::new(98, RegClass::KReg(8)),
                forge_isa_runtime::machine::frame::FrameAddress::from_fp(0),
                4,
                &mut sink
            )
            .is_err()
    );
}

#[test]
fn hidden_pointer_reserves_its_narrow_alias_view() {
    let machine = forge_codegen::arch::x86::TargetMachine::new();
    let target = MachineAbiTarget::new(&machine, TyView::ptr(8));
    let mut registry = forge_abi::builtin::registry().unwrap();
    registry
        .insert_rules_toml(
            r#"
name = "alias_probe"
parent = "c"
classify = [{ when = { kind = "scalar" }, do = { direct = { pool = "int" } } }]
hidden = { sret = [{ input={kind='fixed',pool= "hidden" } }] }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml(
            r#"
isa = "x86_64"
conv = "alias_probe"
[pools]
hidden = ["RCX"]
int = ["ECX", "EDX"]
"#,
        )
        .unwrap();
    let sig = forge_abi::Signature::new(
        vec![
            ("out".into(), TyView::ptr(8)),
            ("value".into(), TyView::int(4, 4)),
        ],
        None,
    )
    .with_attrs(vec![forge_abi::DeclAttrs {
        sret: true,
        ..Default::default()
    }]);
    let plan = registry.plan(&target, "alias_probe", &sig).unwrap();
    assert_ne!(target.reg_index("RCX"), target.reg_index("ECX"));
    match &plan.args[1].place {
        forge_abi::Placement::Reg { reg, .. } => assert_eq!(reg.name, "EDX"),
        other => panic!("unexpected argument: {other:?}"),
    }
}
