//! 命名参数边界是分配器状态，不是最终参数的寄存器计数。
//! 窄布局仅验证规划与初值，不宣称提供对应原生 ISA 的执行支持。
use forge_abi::{AbiBinding, AbiRules, AbiTarget, Signature, TyView};
use forge_codegen::pipeline::abi_target::{plan_for_shapes, plan_for_signature, va_info};
use forge_ir::RegClass;
use forge_isa_runtime::machine::call_layout::VaInitVal;
use forge_isa_runtime::machine::call_plan::CallRequest;

struct NarrowTarget {
    pointer: u32,
    register: u8,
}

impl AbiTarget for NarrowTarget {
    fn register_topology(&self) -> forge_ir::RegTopology {
        // 此测试机器的每个目录项是独立资源；编号相同不表示跨文件别名。
        forge_ir::RegTopology::new((0..self.reg_count()).map(|i| {
            let class = self.reg_class(i);
            let region = forge_ir::RegRegion::new(i, 0, u32::from(class.bits()));
            (
                forge_ir::PReg::new(self.reg_slot(i), class),
                forge_ir::RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.pointer)
    }
    fn isa_name(&self) -> &str {
        "narrow"
    }
    fn reg_count(&self) -> u32 {
        8
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i < 8).then(|| format!("r{i}"))
    }
    fn reg_class(&self, i: u32) -> RegClass {
        if i < 4 {
            RegClass::GPR(u16::from(self.register) * 8)
        } else {
            RegClass::FPR(128)
        }
    }
    fn reg_slot(&self, i: u32) -> u32 {
        i % 4
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('r')?.parse().ok().filter(|i| *i < 8)
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..8).collect()
    }
}

#[test]
fn named_boundary_separates_pointer_register_and_cursor_widths() {
    let binding = AbiBinding::from_toml(
        "isa = \"narrow\"\nconv = \"narrow\"\n[pools]\nint = [0, 1, 2, 3]\nfloat = [4, 5, 6, 7]",
    )
    .unwrap();
    for pointer in [1, 2, 4, 8] {
        for register in [1, 2, 4, 8] {
            for cursor in [1, 2, 4, 8] {
                for signed in [false, true] {
                    let target = NarrowTarget { pointer, register };
                    let mut rules = AbiRules::from_toml(
                        r#"
name = "narrow"
stack_align = 1
stack = { slot_bytes = 1, first_offset_slots = 0 }
classify = [
  { when = { kind = "ptr" }, do = { stack = {} } },
  { when = { kind = "float" }, do = { direct = { pool = "float" } } },
  { when = { kind = "aggregate" }, do = { direct = { pool = "int", slots = "register" } } },
  { when = { kind = "scalar" }, do = { direct = { pool = "int" } } },
]
"#,
                    )
                    .unwrap();
                    let mut shape = forge_abi::rules::preset_va_shape("aapcs64_struct")
                        .unwrap()
                        .clone();
                    // 地址字段与计数器分别定宽；不借用宿主 usize 的布局。
                    shape.size = 3 * pointer + 2 * cursor;
                    shape.align = 1;
                    for (i, field) in shape.fields.iter_mut().enumerate() {
                        (field.offset, field.size) = if i < 3 {
                            (i as u32 * pointer, pointer)
                        } else {
                            (3 * pointer + (i as u32 - 3) * cursor, cursor)
                        };
                    }
                    let save = shape.save.as_mut().unwrap();
                    save.int_slot = u32::from(register);
                    save.contiguous = false;
                    shape.int_arg.signed_limit = signed;
                    shape.float_arg.signed_limit = signed;
                    rules.hidden.va_list =
                        Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
                    let fixed = vec![
                        ("address".into(), TyView::ptr(pointer)),
                        ("integer".into(), TyView::int(1, 1)),
                        (
                            "float".into(),
                            TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
                        ),
                        (
                            "object".into(),
                            TyView::aggregate(2 * u32::from(register), 1, vec![]),
                        ),
                    ];
                    let definition = Signature::new(fixed.clone(), None).variadic(fixed.len());
                    let mut actual = fixed;
                    actual.extend((0..5).map(|i| (format!("extra{i}"), TyView::int(1, 1))));
                    let call = Signature::new(actual, None).variadic(definition.fixed_count);
                    let plan = |sig: &Signature| {
                        forge_abi::plan_fn(&target, &rules, &binding, sig, None).unwrap()
                    };
                    let def_plan = plan(&definition);
                    let call_plan = plan(&call);
                    let start = &def_plan.va_area.as_ref().unwrap().start;
                    assert_eq!(
                        (start.int_slots, start.float_slots, start.stack_bytes),
                        (3, 1, pointer)
                    );
                    assert!(call_plan.stack.arg_area_bytes > start.stack_bytes);
                    let init = va_info(&def_plan).unwrap().init.unwrap();
                    assert_eq!(init, va_info(&call_plan).unwrap().init.unwrap());
                    let gp_bytes = 4 * u32::from(register);
                    assert_eq!(init.fields[0], VaInitVal::FrameOff(i64::from(pointer)));
                    assert_eq!(
                        init.fields[1],
                        VaInitVal::SaveOff(if signed { gp_bytes } else { 0 })
                    );
                    assert_eq!(
                        init.fields[2],
                        VaInitVal::SaveOff(if signed { gp_bytes + 64 } else { 0 })
                    );
                    let gp = if signed {
                        -i64::from(register)
                    } else {
                        3 * i64::from(register)
                    };
                    let fp = if signed {
                        -48
                    } else {
                        i64::from(gp_bytes) + 16
                    };
                    assert_eq!(init.fields[3], VaInitVal::Imm(gp as u64));
                    assert_eq!(init.fields[4], VaInitVal::Imm(fp as u64));
                }
            }
        }
    }
}

#[test]
fn caller_home_cursor_uses_target_slots_across_the_stack_boundary() {
    let binding =
        AbiBinding::from_toml("isa = \"narrow\"\nconv = \"home\"\n[pools]\nint = [0, 1, 2, 3]")
            .unwrap();
    for pointer in [1, 2, 4, 8] {
        for register in [1, 2, 4, 8] {
            for slot in [u32::from(register), 2 * u32::from(register)] {
                let target = NarrowTarget { pointer, register };
                let mut rules = AbiRules::from_toml(
                    r#"
name = "home"
position = "by_position"
stack_align = 1
classify = [{ when = { kind = "scalar" }, do = { direct = { pool = "int" } } }]
"#,
                )
                .unwrap();
                rules.stack.slot_bytes = slot;
                rules.stack.first_offset_slots = 2;
                rules.shadow_bytes = 4 * slot;
                let mut shape = forge_abi::rules::preset_va_shape("win64_home")
                    .unwrap()
                    .clone();
                // 合成 ABI 只复用 home 形状，不借用 Win64 的八字节地址/槽常量。
                shape.size = pointer;
                shape.align = pointer;
                shape.fields[0].size = pointer;
                let save = shape.save.as_mut().unwrap();
                save.int_slot = slot;
                save.frame_offset = Some((2 * slot) as i32);
                shape.int_arg.step = Some(slot);
                shape.float_arg.step = Some(slot);
                shape.aggregate_arg = None;
                rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
                if slot > u32::from(register) {
                    // 保存槽声明的是实际存储字节数，不能从更窄寄存器读出完整槽。
                    // 原测试只核对游标，误把无法发射的保存计划当作合法布局。
                    let sig = Signature::new(vec![], None).variadic(0);
                    assert!(forge_abi::plan_fn(&target, &rules, &binding, &sig, None).is_err());
                    continue;
                }
                for named in [0, 1, 3, 4, 5] {
                    let fixed: Vec<_> = (0..named)
                        .map(|i| (format!("a{i}"), TyView::int(1, 1)))
                        .collect();
                    let definition = Signature::new(fixed.clone(), None).variadic(named);
                    let mut actual = fixed;
                    actual.push(("unnamed".into(), TyView::int(1, 1)));
                    let call = Signature::new(actual, None).variadic(named);
                    let plan = |sig: &Signature| {
                        forge_abi::plan_fn(&target, &rules, &binding, sig, None).unwrap()
                    };
                    let def = plan(&definition);
                    let call = plan(&call);
                    let info = va_info(&def).unwrap();
                    assert_eq!(info.size, pointer);
                    let saved = info.save.as_ref().unwrap();
                    assert_eq!(saved.size, 4 * slot);
                    assert!(saved.slots.iter().all(|s| s.size == slot));
                    let init = info.init.unwrap();
                    assert_eq!(init, va_info(&call).unwrap().init.unwrap());
                    // 每个位置恰占一个槽，所以未命名参数地址在边界两侧服从同一等式。
                    assert_eq!(
                        init.fields,
                        vec![VaInitVal::FrameOff(i64::from(slot) * (2 + named as i64))],
                        "pointer={pointer}, register={register}, slot={slot}, named={named}"
                    );
                }
                // home 不是任意局部保存区：范围不接栈、大小不等于 shadow 均拒绝。
                let sig = Signature::new(vec![], None).variadic(0);
                let mut bad = rules.clone();
                bad.shadow_bytes += slot;
                assert!(forge_abi::plan_fn(&target, &bad, &binding, &sig, None).is_err());
                for defect in 0..3 {
                    let mut bad = rules.clone();
                    let forge_abi::rules::VaListDecl::Shape(shape) =
                        bad.hidden.va_list.as_mut().unwrap()
                    else {
                        unreachable!()
                    };
                    match defect {
                        0 => shape.float_arg.base = Some("cursor".into()),
                        1 => shape.float_arg.overflow = Some("cursor".into()),
                        _ => shape.float_arg.step = Some(2 * slot),
                    }
                    // 同一地址游标不能因参数类型不同改变地址解释或槽间距。
                    assert!(forge_abi::plan_fn(&target, &bad, &binding, &sig, None).is_err());
                }
                let forge_abi::rules::VaListDecl::Shape(shape) =
                    rules.hidden.va_list.as_mut().unwrap()
                else {
                    unreachable!()
                };
                shape.save.as_mut().unwrap().frame_offset = Some(0);
                assert!(forge_abi::plan_fn(&target, &rules, &binding, &sig, None).is_err());
            }
        }
    }
}

#[test]
fn hidden_sret_and_shared_positions_are_included() {
    let registry = forge_abi::builtin::registry().unwrap();
    let tm = forge_codegen::x86::TargetMachine::new();
    let sig = Signature::new(
        vec![(
            "float".into(),
            TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
        )],
        Some(TyView::aggregate(32, 8, vec![])),
    )
    .variadic(1);
    {
        let plan = plan_for_signature(&tm, &registry, "sysv64", &sig, TyView::ptr(8)).unwrap();
        let va = va_info(&plan).unwrap();
        let init = va.init.unwrap();
        assert_eq!(init.fields[va.arg_rules.int.cursor], VaInitVal::Imm(8));
        assert_eq!(init.fields[va.arg_rules.float.cursor], VaInitVal::Imm(64));
    }
    let plan = plan_for_signature(&tm, &registry, "win64", &sig, TyView::ptr(8)).unwrap();
    assert_eq!(
        va_info(&plan).unwrap().init.unwrap().fields,
        vec![VaInitVal::FrameOff(32)]
    );
    assert_eq!(plan.args[0].copies[0].reg.name, "RDX");
    // AAPCS64 的隐藏结果地址使用独立 x8，不消耗 x0..x7。
    let tm = forge_codegen::arm64::TargetMachine::new();
    let plan = plan_for_signature(&tm, &registry, "aapcs64", &sig, TyView::ptr(8)).unwrap();
    let va = va_info(&plan).unwrap();
    let init = va.init.unwrap();
    assert_eq!(
        init.fields[va.arg_rules.int.cursor],
        VaInitVal::Imm((-64i64) as u64)
    );
    assert_eq!(
        init.fields[va.arg_rules.float.cursor],
        VaInitVal::Imm((-112i64) as u64)
    );
}

#[test]
fn named_count_beyond_signature_is_rejected() {
    let registry = forge_abi::builtin::registry().unwrap();
    let sig = Signature::new(vec![], None).variadic(1);
    let error = plan_for_signature(
        &forge_codegen::arm64::TargetMachine::new(),
        &registry,
        "aapcs64",
        &sig,
        TyView::ptr(8),
    )
    .unwrap_err();
    assert!(error.to_string().contains("命名参数个数超过"));
}

#[test]
fn linear_start_skips_named_stack_arguments_after_register_exhaustion() {
    let registry = forge_abi::builtin::registry().unwrap();
    let tm = forge_codegen::riscv64::TargetMachine::new();
    for count in [0, 1, 7, 8, 9, 11] {
        let sig = Signature::new(
            (0..count)
                .map(|i| (format!("a{i}"), TyView::int(8, 8)))
                .collect(),
            None,
        )
        .variadic(count);
        let plan = plan_for_signature(&tm, &registry, "lp64d", &sig, TyView::ptr(8)).unwrap();
        let init = va_info(&plan).unwrap().init.unwrap();
        let expected = if count < 8 {
            VaInitVal::SaveOff(count as u32 * 8)
        } else {
            VaInitVal::FrameOff(i64::from(plan.stack.first_arg_offset) + (count as i64 - 8) * 8)
        };
        assert_eq!(init.fields, vec![expected], "named = {count}");
    }
}

#[test]
fn call_shape_never_rewrites_the_target_registers_using_host_cfg() {
    let registry = forge_abi::builtin::registry().unwrap();
    let tm = forge_codegen::arm64::TargetMachine::new();
    // 命名 HFA 消耗两个 FP 槽，不能按 Placement::Reg 的数量重新计数。
    let args = vec![
        TyView::agg(
            16,
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); 2],
        ),
        TyView::int(8, 8),
        TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
    ];
    let req = CallRequest::new("aapcs64", TyView::ptr(8))
        .args(args.clone())
        .variadic(2);
    let direct = Signature::new(
        args.into_iter()
            .enumerate()
            .map(|(i, ty)| (format!("a{i}"), ty))
            .collect(),
        None,
    )
    .variadic(2);
    assert_eq!(
        plan_for_shapes(&tm, &registry, &req).unwrap(),
        plan_for_signature(&tm, &registry, "aapcs64", &direct, TyView::ptr(8)).unwrap(),
    );

    let tm = forge_codegen::x86::TargetMachine::new();
    let req = CallRequest::new("win64", TyView::ptr(8))
        .args([
            TyView::int(8, 8),
            TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
        ])
        .variadic(1);
    let plan = plan_for_shapes(&tm, &registry, &req).unwrap();
    assert_eq!(
        plan.args[1].place.as_reg().unwrap().slot,
        1,
        "共享位置必须保留 XMM1"
    );
}
