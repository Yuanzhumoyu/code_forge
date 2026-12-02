use super::*;
use crate::pipeline::agg_expand::{IrSize, Place, Places};

#[test]
fn unsupported_call_stack_obligations_keep_capability_identity() {
    for (alignment, pop, expected) in [
        (32, forge_abi::CalleePop::None, "ABI_CALL_REALIGNMENT"),
        (16, forge_abi::CalleePop::Fixed(8), "ABI_CALLEE_POP_CALL"),
    ] {
        let mut registry = forge_abi::builtin::registry().unwrap();
        let mut rules = registry.rules("sysv64").unwrap().clone();
        rules.name = "custom_stack".into();
        rules.stack_align = alignment;
        rules.callee_pop = pop;
        registry.insert_rules(rules).unwrap();
        let mut binding = registry.binding("x86_64", "sysv64").unwrap().clone();
        binding.conv = "custom_stack".into();
        registry.insert_binding(binding).unwrap();
        let types = TypeContext::new();
        let mut builder = FunctionBuilder::new(
            "call_stack",
            types.clone(),
            FunctionSignature::new(&[], &[]),
        );
        builder.create_entry_block();
        builder.call_with_site(
            FuncRef::new(0),
            &[],
            &[],
            &[],
            CallSite {
                convention: Some(CallConvId::named("custom_stack")),
                ..Default::default()
            },
        );
        builder.ret(&[]);
        let function = builder.finish().unwrap();
        Verifier::with_ctx(types).verify(&function).unwrap();
        let error = plan_abi_edges(
            &function,
            &crate::x86::TargetMachine::new(),
            &registry,
            "sysv64",
            None,
        )
        .unwrap_err();
        assert_eq!(error.gap_id().as_deref(), Some(expected));
    }
    // 非法约定先在注册入口拒绝，不得被当成可重对齐的合法调用计划。
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("sysv64").unwrap().clone();
    rules.stack_align = 0;
    assert!(registry.insert_rules(rules).is_err());
}

#[test]
fn byval_objects_share_engine_carriers_across_layouts() {
    for bits in [8u32, 16, 24, 32, 64] {
        for endian in ["e", "E"] {
            let types = TypeContext::new();
            types.borrow_mut().data_layout = DataLayout::parse(&format!(
                "{endian}-p:{bits}:{}-i24:8-f64:64-v128:128",
                bits.next_power_of_two()
            ))
            .unwrap();
            let objects = [
                types.int_ty(24),
                TypeId::F64,
                types.vector_ty(TypeId::I8, 16),
            ];
            for object in objects {
                let mut b = FunctionBuilder::new(
                    "byval",
                    types.clone(),
                    FunctionSignature::new(&[(TypeId::PTR, "object")], &[]),
                );
                let (_, params) = b.create_entry_block();
                b.call(FuncRef::new(0), &params, &[]);
                b.ret(&[]);
                let mut function = b.finish().unwrap();
                let attr = ParamAttributes {
                    byval: Some(object),
                    ..Default::default()
                };
                function.param_attrs = vec![attr.clone()];
                let call = function
                    .dfg
                    .insts()
                    .find(|(_, i)| i.opcode == Opcode::Call)
                    .unwrap()
                    .0;
                function.dfg.inst_mut(call).param_attrs = smallvec::smallvec![attr];
                let machine = crate::x86::TargetMachine::new();
                let registry = forge_abi::builtin::registry().unwrap();
                let edges = plan_abi_edges(&function, &machine, &registry, "sysv64", None).unwrap();
                let entry = edges.entry_plan.as_ref().unwrap();
                assert_eq!(entry.args[0].parts, edges.call_plans[call].args[0].parts);
                let mut places = Places::default();
                super::super::agg_param::expand_large_agg_params(
                    &mut function,
                    &edges,
                    &mut places,
                )
                .unwrap();
                super::super::agg_call::expand_agg_call_args(&mut function, &edges, &mut places)
                    .unwrap();
                let projected =
                    super::super::abi_projection::finish(&function, &edges, false).unwrap();
                for plan in [projected.entry.as_ref().unwrap(), &projected.calls[call]] {
                    assert_eq!(plan.args.len(), 1);
                    assert_eq!(plan.args[0].place, entry.args[0].place);
                    assert_eq!(plan.args[0].size, types.borrow().size_bytes(object));
                }
                // 模型测试只改变目标布局，不执行 x86 代码；两端须恢复相同类型的普通访存。
                assert_eq!(function.param_types(), vec![object]);
                assert!(function.param_attrs.iter().all(|a| a.byval.is_none()));
                assert!(
                    function
                        .dfg
                        .inst_data(call)
                        .param_attrs
                        .iter()
                        .all(|a| a.byval.is_none())
                );
                Verifier::with_ctx(types.clone()).verify(&function).unwrap();
            }
        }
    }
}

/// 建一个"含聚合形参 + 聚合返回"的函数（够触发计划里的两条路径）。
fn fixture() -> Function {
    use forge_ir::ir::builder::FunctionBuilder;
    use forge_ir::ir::types::{FunctionSignature, TypeContext};

    let ctx = TypeContext::new();
    let agg = ctx
        .borrow_mut()
        .struct_anon(vec![TypeId::I64, TypeId::I64, TypeId::I64], false);
    let sig = FunctionSignature::new(&[(agg, "s")], &[agg]);
    let mut b = FunctionBuilder::new("plan_fixture", ctx, sig);
    let (e, ps) = b.create_block_with_params(&[(agg, "s")]);
    b.switch_to_block(e);
    b.ret(&[ps[0]]);
    b.finish().expect("build")
}

/// **计划相只读**（M1 的硬判据）：跑完 `plan_abi_edges` 后 IR 规模**一个字节都没变**。
///
/// 为什么值钱：两相化的全部收益来自"决策不改写"。一旦有人在计划里顺手建了个值/指令，
/// 这条立刻红——而"顺手改一下"正是 v23 那四个缺陷的共同形状。
#[test]
fn plan_is_read_only() {
    let f = fixture();
    let before = IrSize::of(&f);
    let m = crate::arch::x86::TargetMachine::new();
    let edges = plan_abi_edges(
        &f,
        &m,
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        None,
    )
    .expect("plan");
    let after = IrSize::of(&f);
    assert_eq!(before.insts, after.insts, "计划相不得新增/删除指令");
    assert_eq!(before.values, after.values, "计划相不得新增值");
    assert_eq!(before.consts, after.consts, "计划相不得新增常量");
    // 这个夹具：一个 24 字节聚合形参（win64 ⇒ by-ref 指针）+ 一个 24 字节返回（⇒ sret）
    assert!(
        edges.actionable() >= 2,
        "夹具应至少给出形参与返回两条可动边界：{:?}",
        edges.summary()
    );
    assert_eq!(edges.params.len(), 1);
    let p = edges.param_of(0).expect("形参 #0 应在计划里");
    assert!(
        matches!(p.place, Placement::Indirect { .. }),
        "win64 的 24B 形参应走 by-ref：{:?}",
        p.place
    );
    assert!(
        matches!(edges.ret, Some(RetLoc::Indirect { .. })),
        "win64 的 24B 返回应走 sret：{:?}",
        edges.ret
    );
}

/// 入口的参数和返回一起规划，隐藏参数预留不会丢失。
#[test]
fn one_plan_for_the_whole_entry() {
    let f = fixture();
    let m = crate::arch::x86::TargetMachine::new();
    let edges = plan_abi_edges(
        &f,
        &m,
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        None,
    )
    .expect("plan");
    assert_eq!(
        edges.plans,
        1,
        "同一入口的参数与返回必须同时分类：{}",
        edges.summary()
    );
}

/// 间接返回是 ABI 事实，不依赖对象是否超过最大整数寄存器宽度。
#[test]
fn indirect_float_results_keep_typed_memory_on_entry_and_call() {
    let mut registry = forge_abi::builtin::registry().unwrap();
    registry
        .insert_rules_toml(
            r#"
name = "indirect_float"
parent = "win64"
ret_classify = [{ when = { kind = "float" }, do = { indirect = { via = "hidden_sret" } } }]
"#,
        )
        .unwrap();
    let binding =
        include_str!("../../../../../../foundation/forge-abi/conventions/win64-x86_64.toml")
            .replace("conv = \"win64\"", "conv = \"indirect_float\"");
    registry.insert_binding_toml(&binding).unwrap();
    let sig = FunctionSignature::new(&[], &[TypeId::F64]);
    let mut b = FunctionBuilder::new("indirect_float", TypeContext::new(), sig);
    b.create_entry_block();
    let result = b.call(forge_ir::FuncRef::new(0), &[], &[TypeId::F64])[0];
    b.ret(&[result]);
    let mut function = b.finish().unwrap();
    let machine = crate::arch::x86::TargetMachine::new();
    let edges = plan_abi_edges(&function, &machine, &registry, "indirect_float", None).unwrap();
    assert!(matches!(edges.ret, Some(RetLoc::Indirect { .. })));
    assert_eq!(edges.call_results.len(), 1);
    let mut places = Places::default();
    super::super::agg_call::expand_large_agg_call_results(&mut function, &edges, &mut places)
        .unwrap();
    let sret = super::super::agg_call::expand_sret_return(&mut function, &edges).unwrap();
    super::super::agg_call::expand_large_agg_ret(&mut function, &edges, &mut places, sret).unwrap();
    assert!(function.dfg.insts().any(|(_, i)| i.opcode == Opcode::Fload));
    assert!(
        function
            .dfg
            .insts()
            .any(|(_, i)| i.opcode == Opcode::Fstore)
    );
    Verifier::with_ctx(function.types.clone())
        .verify(&function)
        .unwrap();
}

/// 间接传递由规则决定：短向量和浮点也走同一物化路径，没有 16B 门槛。
#[test]
fn indirect_objects_materialize_before_emission_across_layouts() {
    for bits in [8u32, 16, 24, 32, 64] {
        for endian in ["e", "E"] {
            for vector in [false, true] {
                let types = TypeContext::new();
                let pointer_align = bits.next_power_of_two();
                types.borrow_mut().data_layout =
                    DataLayout::parse(&format!("{endian}-p:{bits}:{pointer_align}-i8:8-f32:32"))
                        .unwrap();
                let object = if vector {
                    types.vector_ty(TypeId::I8, 3)
                } else {
                    TypeId::F32
                };
                let size = types.borrow().size_bytes(object);
                let mut builder = FunctionBuilder::new(
                    "indirect_objects",
                    types.clone(),
                    FunctionSignature::new(&[(object, "value")], &[object]),
                );
                let (_, params) = builder.create_entry_block();
                let result = builder.call(FuncRef::new(0), &params, &[object])[0];
                builder.ret(&[result]);
                let mut function = builder.finish().unwrap();
                let call = function
                    .dfg
                    .insts()
                    .find(|(_, i)| i.opcode == Opcode::Call)
                    .unwrap()
                    .0;
                // 调用副本要求的对齐独立于对象大小、目标指针和 ABI 槽步长。
                function.dfg.inst_mut(call).param_attrs = smallvec::smallvec![ParamAttributes {
                    align: 32,
                    ..Default::default()
                }];
                let mut registry = forge_abi::builtin::registry().unwrap();
                let kind = if vector { "vector" } else { "float" };
                registry.insert_rules_toml(&format!(
                        "name = 'indirect_objects'\nparent = 'win64'\nclassify = [{{ when = {{ kind = '{kind}' }}, do = {{ indirect = {{ via = 'caller_stack_copy' }} }} }}, {{ when = {{ kind = 'ptr' }}, do = {{ direct = {{ pool = 'object_address' }} }} }}]\nret_classify = [{{ when = {{ kind = '{kind}' }}, do = {{ indirect = {{ via = 'hidden_sret' }} }} }}]\n"
                    )).unwrap();
                let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
                binding.conv = "indirect_objects".into();
                // 共享位置 0 已被 sret 使用，地址必须选专用池的位置 1；物化不能重排为整数池。
                binding.pools.insert(
                    "object_address".into(),
                    vec![
                        forge_abi::RegSelector::Name("XMM2".into()),
                        forge_abi::RegSelector::Name("XMM3".into()),
                    ],
                );
                registry.insert_binding(binding).unwrap();
                let edges = plan_abi_edges(
                    &function,
                    &crate::x86::TargetMachine::new(),
                    &registry,
                    "indirect_objects",
                    None,
                )
                .unwrap();
                assert_eq!(
                    (
                        edges.params.len(),
                        edges.call_args.len(),
                        edges.call_results.len()
                    ),
                    (1, 1, 1)
                );
                let mut places = Places::default();
                super::super::agg_param::expand_large_agg_params(
                    &mut function,
                    &edges,
                    &mut places,
                )
                .unwrap();
                let sret =
                    super::super::agg_call::expand_sret_return(&mut function, &edges).unwrap();
                super::super::agg_call::expand_large_agg_call_results(
                    &mut function,
                    &edges,
                    &mut places,
                )
                .unwrap();
                super::super::agg_call::expand_agg_call_args(&mut function, &edges, &mut places)
                    .unwrap();
                super::super::agg_call::expand_large_agg_ret(
                    &mut function,
                    &edges,
                    &mut places,
                    sret,
                )
                .unwrap();
                let projected =
                    super::super::abi_projection::finish(&function, &edges, true).unwrap();
                for plan in [projected.entry.as_ref().unwrap(), &projected.calls[call]] {
                    assert_eq!(plan.ret, RetLoc::Void);
                    assert_eq!(plan.args.len(), 2);
                    assert_eq!(plan.args[1].place.as_reg().unwrap().name, "XMM3");
                    assert!(
                        plan.args
                            .iter()
                            .all(|arg| arg.place.as_reg().is_some() && arg.size == bits / 8)
                    );
                }
                assert!(function.dfg.inst_data(call).results.is_empty());
                assert!(
                    function
                        .dfg
                        .insts()
                        .filter(|(_, i)| i.opcode == Opcode::Alloca)
                        .any(|(_, i)| {
                            let slot = AllocaInfo::decode(&i.immediates).unwrap();
                            slot.count == u64::from(size) && slot.align == 32
                        })
                );
                Verifier::with_ctx(types).verify(&function).unwrap();
            }
        }
    }
}

#[test]
fn stack_aggregate_offsets_include_preceding_arguments() {
    let types = forge_ir::TypeContext::new();
    let agg = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let params = [
        (TypeId::I64, "a"),
        (TypeId::I64, "b"),
        (TypeId::I64, "c"),
        (TypeId::I64, "d"),
        (TypeId::I64, "e"),
        (TypeId::I64, "f"),
        (TypeId::I64, "stack_scalar"),
        (agg, "first"),
        (agg, "second"),
    ];
    let mut builder =
        FunctionBuilder::new("stack_offsets", types, FunctionSignature::new(&params, &[]));
    builder.create_entry_block();
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    let machine = crate::arch::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    let edges = plan_abi_edges(&function, &machine, &registry, "sysv64", None).unwrap();
    // SysV 的 6 个整数参数用完寄存器；栈参数区从 fp+16 开始，先占一个 i64，
    // 后面两份 24 字节聚合依次位于 fp+24、fp+48，不能复用单类型探针的 fp+16。
    assert_eq!(edges.param_of(7).unwrap().place.stack_offset(), Some(24));
    assert_eq!(edges.param_of(8).unwrap().place.stack_offset(), Some(48));
}

#[test]
fn call_plan_preserves_duplicate_values_and_variadic_prefix() {
    let types = TypeContext::new();
    let pair = types.borrow_mut().struct_anon(vec![TypeId::I64; 2], false);
    let mut builder = FunctionBuilder::new(
        "repeated",
        types,
        FunctionSignature::new(&[(pair, "a")], &[]),
    );
    let (_, args) = builder.create_entry_block();
    let first = builder.call(FuncRef::new(0), &[args[0], args[0]], &[]);
    assert!(first.is_empty());
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    let machine = crate::arch::arm64::TargetMachine::new();
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("aapcs64").unwrap().clone();
    rules.variadic_stack_only = true;
    registry.insert_rules(rules).unwrap();
    let mut declaration = function.clone();
    let mut signature = declaration.types.get_signature(declaration.signature);
    signature.variadic = true;
    declaration.signature = declaration.types.borrow_mut().register_signature(signature);
    let sigs = ModuleSigs::new(
        function.types.borrow().data_layout.clone(),
        None,
        vec![forge_ir::FuncSigEntry::from_function(&declaration).unwrap()],
    )
    .unwrap();
    let edges = plan_abi_edges(&function, &machine, &registry, "aapcs64", Some(&sigs)).unwrap();
    // 请求显式将未命名实参设为走栈（这是测试约定，并非系统 AAPCS64）。第一个位置仍在寄存器，
    // 第二个位置必须使用模块表指定的未命名分类，不能由类型缓存覆盖。
    assert_eq!(edges.call_args.len(), 2);
    assert!(matches!(
        edges.call_args[0].loc.place,
        Placement::RegPair { .. }
    ));
    assert!(matches!(
        edges.call_args[1].loc.place,
        Placement::StackByVal { offset: 0, .. }
    ));
    assert_eq!(edges.call_args[0].val, edges.call_args[1].val);
    assert_eq!((edges.call_args[0].index, edges.call_args[1].index), (0, 1));
    assert_eq!(edges.plans, 2, "入口和调用点各一次整签名规划");
}

#[test]
fn wide_integer_stack_contract_is_not_silently_resplit() {
    let types = TypeContext::new();
    let params = [
        (TypeId::I64, "a"),
        (TypeId::I64, "b"),
        (TypeId::I64, "c"),
        (TypeId::I64, "d"),
        (TypeId::I64, "e"),
        (TypeId::I128, "wide"),
    ];
    let mut builder =
        FunctionBuilder::new("wide_stack", types, FunctionSignature::new(&params, &[]));
    builder.create_entry_block();
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    let machine = crate::arch::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    // SysV 只剩一个整数寄存器，i128 必须整体落栈；拆成两个 i64 会一半进 R9、
    // 一半进栈。先登记完整栈对象，再由有类型的 Load 拆肢，不重算参数位置。
    let edges = plan_abi_edges(&function, &machine, &registry, "sysv64", None).unwrap();
    assert_eq!(edges.params.len(), 1);
    assert_eq!(edges.params[0].index, 5);
    assert!(matches!(
        edges.params[0].loc.place,
        Placement::Stack { size: 16, .. }
    ));
}

/// **位置表写一次**：同一值计划两次是计划本身的 bug（不是运行时数据问题）。
///
/// 为什么值钱：旧的位置表时代"值要么在段里、要么在内存里"由多个 pass 陆续写入，
/// 后写的会**覆盖**前写的（正是 pass 次序敏感的根源）。新表把这件事变成硬约束。
#[test]
fn place_is_written_once() {
    let mut f = fixture();
    let v = f.dfg.make_value(TypeId::I64, ValueDef::Param(f.entry(), 0));
    let addr = f.dfg.make_value(TypeId::PTR, ValueDef::Param(f.entry(), 0));
    let mut places = Places::default();
    places.set(v, Place::Mem(addr));
    assert!(matches!(places.get(v), Some(Place::Mem(_))));
    // 第二次写：测试环境下必须 panic（debug 断言），这里用 catch_unwind 钉住行为。
    let second = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut f2 = fixture();
        let v2 = f2
            .dfg
            .make_value(TypeId::I64, ValueDef::Param(f2.entry(), 0));
        let a2 = f2
            .dfg
            .make_value(TypeId::PTR, ValueDef::Param(f2.entry(), 0));
        let mut p2 = Places::default();
        p2.set(v2, Place::Mem(a2));
        p2.set(v2, Place::Mem(a2));
    }));
    assert!(second.is_err(), "同一值写两次必须被钉住（不得静默覆盖）");
}
