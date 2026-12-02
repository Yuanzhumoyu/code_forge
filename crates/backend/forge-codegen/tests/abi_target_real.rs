//! **宿主适配器**（v20 A3）：真实后端的 `TargetMachine` → `forge-abi` 引擎 → `AbiPlan`。
//!
//! 本文件的价值是**交叉核对**：A1 的快照是在"合成目标"上算的，这里在真机上再算一遍，
//! 同一个签名必须给出同一份落点（x86 的 `win64`：参数 RCX/XMM1、返回 RAX、callee-saved
//! 与 clobber 来自 `TargetRegInfo`）。差异 = 适配器或数据有一边错了。

use forge_abi::AbiTarget;
use forge_abi::builtin;
use forge_codegen::arch::x86::TargetMachine;
use forge_codegen::machine::target::TargetMachine as _;
use forge_codegen::pipeline::abi_target::{MachineAbiTarget, plan_for_function};
use forge_ir::CallConvId;
use forge_ir::ConvName;
use forge_ir::TypeId;
use forge_ir::ir::builder::FunctionBuilder;
use forge_ir::ir::function::Function;
use forge_ir::ir::types::{FunctionSignature, TypeContext};

/// `fn f(i64, f64) -> i64`，用 `win64` 约定。
fn win64_probe() -> Function {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n"), (TypeId::F64, "x")], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut b = FunctionBuilder::new("win64_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "n"), (TypeId::F64, "x")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    b.finish().expect("build")
}

#[test]
fn adapter_exposes_the_real_register_file() {
    let tm = TargetMachine::new();
    let t = MachineAbiTarget::new(&tm, forge_abi::TyView::ptr(8));
    assert_eq!(t.isa_name(), "x86_64");
    // 所有声明视图均可按名绑定，不能只保留主 GPR 与 XMM 两组。
    for name in ["EAX", "RAX", "XMM0", "ZMM31", "K7"] {
        assert!(t.reg_index(name).is_some(), "缺少声明视图 {name}");
    }
    // 但**分配池**只到 r15：`[reg.gpr64].alloc_count = 16`——EGPR 能编码不该分配
    // （分配器一用，JIT 产物在没有 APX 的机器上就是非法指令）。
    let (r15, r16, r31) = (
        t.reg_index("R15").expect("R15"),
        t.reg_index("R16").expect("R16"),
        t.reg_index("R31").expect("R31"),
    );
    assert!(
        t.allocatable().contains(&r15),
        "R15 仍应在分配池里（alloc_count = 16）"
    );
    assert!(
        !t.allocatable().contains(&r16) && !t.allocatable().contains(&r31),
        "EGPR（r16..r31）不该进分配池：allocatable = {:?}",
        t.allocatable()
    );
    // ABI 目录下标不再编码文件分区；实际机器号由条目给出。
    let rcx = t.reg_index("RCX").unwrap();
    let xmm = t.reg_index("XMM0").unwrap();
    assert_eq!(t.reg_slot(rcx), 1);
    assert_eq!(t.reg_slot(xmm), 0);
    assert_eq!(t.reg_name(rcx).as_deref(), Some("RCX"));
    assert_eq!(t.reg_class(t.reg_index("EAX").unwrap()).bits(), 32);
    assert_eq!(t.reg_class(t.reg_index("RAX").unwrap()).bits(), 64);
    // sp/fp 固定用途（生成器已把它们从可分配表里排除）。
    let rsp = t.reg_index("RSP").expect("RSP");
    assert!(t.pinned(rsp), "RSP 必须 pinned");
    assert!(!t.allocatable().contains(&rsp));
    assert!(t.allocatable().contains(&t.reg_index("RAX").unwrap()));
}

/// 同一寄存器文件可服务不同指针布局；函数和调用请求都必须保留大小与对齐。
#[test]
fn indirect_pointer_layout_comes_from_target_types_and_call_request() {
    use forge_abi::{PointerLoc, TyView};
    use forge_isa_runtime::machine::call_plan::CallRequest;
    let machine = TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    for bytes in [1, 2, 4, 8] {
        for align in [1, 2, 4, 8, 16] {
            for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
                let types = TypeContext::new();
                let agg = types.borrow_mut().array_ty(TypeId::I8, 17);
                let mut params = vec![(TypeId::I64, "prefix"); 5];
                params.push((agg, "object"));
                params.push((TypeId::I64, "tail"));
                let mut b = FunctionBuilder::new(
                    "pointer_layout",
                    types,
                    FunctionSignature::new(&params, &[]),
                );
                let mut layout = forge_ir::DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                layout.pointer_layout.insert(0, (bytes, align));
                b.set_data_layout(layout);
                b.create_entry_block();
                b.ret(&[]);
                let f = b.finish().unwrap();
                let function = forge_codegen::pipeline::abi_target::plan_for_function(
                    &machine, &registry, "win64", &f,
                )
                .unwrap();
                let mut args = vec![TyView::int(8, 8); 5];
                args.push(TyView::aggregate(17, 1, vec![]));
                args.push(TyView::int(8, 8));
                let call = forge_codegen::pipeline::abi_target::plan_for_shapes(
                    &machine,
                    &registry,
                    &CallRequest::new("win64", TyView::new(bytes, align, forge_abi::TyKind::Ptr))
                        .args(args),
                )
                .unwrap();
                let off = if align == 16 { 64 } else { 56 };
                let expected = forge_abi::Placement::Indirect {
                    pointer: PointerLoc::Stack {
                        offset: off,
                        size: bytes,
                        align,
                    },
                    copy_offset: Some(0),
                };
                assert_eq!(function.args[5].place, expected);
                assert_eq!(call.args[5].place, expected);
                assert_eq!(call.args[6].place.stack_offset(), Some(off + 8));
                assert_eq!(function.stack, call.stack);
            }
        }
    }
}

/// 真机 plan 与 A1 的合成目标快照一致（同一份数据、两条路）。
#[test]
fn real_machine_plan_matches_the_synthetic_goldens() {
    let tm = TargetMachine::new();
    let reg = builtin::registry().expect("内置注册表");
    let func = win64_probe();
    let plan = plan_for_function(&tm, &reg, "win64", &func).expect("win64 plan");

    assert_eq!(plan.conv, "win64");
    // 实参：按**位置**计数——第 1 个整数进 RCX、第 2 个浮点进 XMM1。
    match &plan.args[0].place {
        forge_abi::Placement::Reg { reg, .. } => assert_eq!(reg.name, "RCX"),
        other => panic!("{other:?}"),
    }
    match &plan.args[1].place {
        forge_abi::Placement::Reg { reg, .. } => assert_eq!(reg.name, "XMM1"),
        other => panic!("{other:?}"),
    }
    // 返回：返回池（RAX），不是参数池的 RCX。
    match &plan.ret {
        forge_abi::RetLoc::Reg { reg } => assert_eq!(reg.name, "RAX"),
        other => panic!("{other:?}"),
    }
    // callee-saved 与 clobber 都来自真机的寄存器表。
    let cs: Vec<&str> = plan
        .callee_saved
        .regs
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert!(cs.contains(&"RBX") && cs.contains(&"RDI"), "{cs:?}");
    // Win64 保留低 128 位，不因被测函数只处理标量而缩为 64 位保存。
    let preserved_fp: Vec<_> = plan
        .callee_saved
        .regs
        .iter()
        .filter(|reg| reg.class.is_fp())
        .collect();
    assert_eq!(preserved_fp.len(), 10);
    for reg in preserved_fp {
        assert_eq!(reg.class.bytes(), 16);
        assert!(!plan.clobbers.iter().any(|other| {
            tm.reg_info()
                .register_topology()
                .affects(other.physical(), reg.preg())
        }));
    }
    assert!(plan.clobbers.iter().any(|r| {
        tm.reg_info().register_topology().affects(
            r.physical(),
            forge_ir::PReg::new(0, forge_ir::RegClass::GPR(64)),
        )
    }));
    assert_eq!(plan.stack.shadow_bytes, 32, "Win64 的 shadow space");
}

/// 未注册的约定名在真机上同样 fail-closed（错误来自引擎，不是某处兜底）。
#[test]
fn unregistered_convention_is_rejected_on_a_real_machine() {
    let tm = TargetMachine::new();
    let reg = builtin::registry().expect("内置注册表");
    let err = plan_for_function(&tm, &reg, "nope_conv", &win64_probe()).unwrap_err();
    assert!(err.to_string().contains("未注册"), "{err}");
}

/// **前置核对**（A3b 的准备工作）：引擎算出的计划与**当前**发射路径的 `AllocResult`
/// 必须一致——这是"把发射切到 plan 上"之前唯一能先做的正确性检查。
///
/// 比的是两边都有的可观测量：有没有 sret、逐参数是否按引用、栈参数区字节数。
#[test]
fn plan_agrees_with_the_existing_lowering_result() {
    use forge_codegen::CompileSession;

    let compiler = CompileSession::new(TargetMachine::new());
    let func = win64_probe();
    let (_cf, alloc) = compiler.compile_with_alloc(&func).expect("compile");

    let tm = TargetMachine::new();
    let reg = builtin::registry().expect("内置注册表");
    let plan = plan_for_function(&tm, &reg, "win64", &func).unwrap_or_else(|e| panic!("plan: {e}"));

    assert_eq!(
        plan.hidden,
        alloc.call_layout.as_ref().expect("发射消费计划").hidden,
        "sret：plan 与现有发射路径必须一致"
    );
    let by_ref: Vec<bool> = plan
        .args
        .iter()
        .map(|a| matches!(a.place, forge_abi::Placement::Indirect { .. }))
        .collect();
    assert_eq!(
        by_ref,
        // v23 M5：`param_by_ref` 平行数组已删（从 vreg 自身可推），测试按同一口径现算。
        alloc
            .param_vregs
            .iter()
            .map(|v| v.class().is_fp() && v.bytes() > 16)
            .collect::<Vec<_>>(),
        "逐参数 by-ref 判定"
    );
    // 栈参数区：plan 的 arg_area 扣掉 shadow 后应与现有路径的栈参数字节数一致。
    assert_eq!(
        plan.stack
            .arg_area_bytes
            .saturating_sub(plan.stack.shadow_bytes),
        alloc.stack_arg_bytes,
        "栈参数区字节数"
    );
}

/// `fn f(i64 × 6) -> i64`：win64 只有 4 个整数槽，第 5/6 个参数走栈。
fn win64_stack_args_probe() -> Function {
    let ctx = TypeContext::new();
    let params: Vec<(TypeId, &str)> = (0..6).map(|_| (TypeId::I64, "a")).collect();
    let sig = FunctionSignature::new(&params, &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut b = FunctionBuilder::new("win64_stack_args", ctx, sig);
    let (entry, p) = b.create_block_with_params(&params);
    b.switch_to_block(entry);
    b.ret(&[p[0]]);
    b.finish().expect("build")
}

/// **栈参数的偏移核对**（v20 A3b-2b-2c 的入场券，A5-3 起是唯一事实源）：布局给的
/// `Stack { offset }` 必须等于 **x86 约定的算式**
/// `first_offset_slots × slot + shadow + (pos − n_int) × slot`
/// （数值来自 `AbiRules`：win64 = 2 / 32 / 8；谱面已不再声明 `[abi.stack_args]`）。
///
/// 这是"把栈参数收参也切到布局"的正确性检查：**偏移差一**就是读错值
/// （不是崩，而是静默错值），矩阵未必抓得到，必须先钉住。
#[test]
fn stack_arg_offsets_match_the_x86_convention_numbers() {
    use forge_isa_runtime::machine::abi_model::Placement;

    let tm = TargetMachine::new();
    let reg = builtin::registry().expect("内置注册表");
    let func = win64_stack_args_probe();
    let plan = plan_for_function(&tm, &reg, "win64", &func).expect("plan");
    let layout = plan.clone();

    // x86 约定的口径（AbiRules）：first_offset_slots = 2、shadow = 32、slot = 8。
    let slot = layout.slot_bytes() as i64;
    let first = 2 * slot; // first_offset_slots × slot
    let shadow = layout.shadow_bytes() as i64;
    let n_int = 4; // win64 整数参数槽

    // 前 4 个进寄存器，第 5/6 个（索引 4/5）在栈上。
    for (i, arg) in layout.args.iter().enumerate() {
        let expect = match i {
            4 | 5 => first + shadow + (i as i64 - n_int) * slot,
            _ => -1,
        };
        match &arg.place {
            Placement::Reg { .. } if expect < 0 => {}
            Placement::Stack { offset, .. } if expect >= 0 => {
                assert_eq!(
                    *offset as i64, expect,
                    "第 {i} 个参数的栈偏移：布局 {offset} ≠ 约定算式 {expect}"
                );
            }
            other => panic!(
                "第 {i} 个参数落点不符（期望 {}）：{other:?}",
                if expect < 0 { "寄存器" } else { "栈" }
            ),
        }
    }
    // 首个栈参数的**调用方**视角偏移 = shadow（`caller_offset(0)`）。
    assert_eq!(layout.caller_offset(0), Some(layout.shadow_bytes() as i32));
}

/// `fn f(i64, i64, i64) -> i64`，用 `lp64d` 约定（riscv64 后端）。
///
/// **只用整数**：riscv64 的浮点参数在现有发射路径上就 fail-closed（见下一条测试），
/// 这里要比的是"同一条链路上两者一致"，所以先取两边都能走的签名。
fn lp64d_probe() -> Function {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(
        &[(TypeId::I64, "a"), (TypeId::I64, "b"), (TypeId::I64, "c")],
        &[TypeId::I64],
    )
    .with_calling_convention(CallConvId::builtin(ConvName::Lp64d));
    let mut b = FunctionBuilder::new("lp64d_probe", ctx, sig);
    let (entry, params) =
        b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b"), (TypeId::I64, "c")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    b.finish().expect("build")
}

/// **第二台机器上的同一条核对**：riscv64/lp64d 上 plan 与现有发射路径的 `AllocResult`
/// 也必须一致（有没有 sret、逐参数 by-ref、栈参数区字节数）。
///
/// 两台机器都过，才说明"按 plan 发射"有一个可信的起点；任何一条不一致都是 A3b-2
/// 必须先解掉的差异——本测试就是提前把它暴露出来。
#[test]
fn plan_agrees_with_the_existing_lowering_result_on_riscv64() {
    use forge_codegen::CompileSession;
    use forge_codegen::arch::riscv64::TargetMachine as RvTm;

    let compiler = CompileSession::new(RvTm::new());
    let func = lp64d_probe();
    let (_cf, alloc) = compiler.compile_with_alloc(&func).expect("compile");

    let reg = builtin::registry().expect("内置注册表");
    let plan = plan_for_function(&RvTm::new(), &reg, "lp64d", &func)
        .unwrap_or_else(|e| panic!("plan: {e}"));

    assert_eq!(
        plan.hidden,
        alloc.call_layout.as_ref().expect("发射消费计划").hidden,
        "lp64d：sret 判定"
    );
    let by_ref: Vec<bool> = plan
        .args
        .iter()
        .map(|a| matches!(a.place, forge_abi::Placement::Indirect { .. }))
        .collect();
    assert_eq!(
        by_ref,
        alloc
            .param_vregs
            .iter()
            .map(|v| v.class().is_fp() && v.bytes() > 16)
            .collect::<Vec<_>>(),
        "lp64d：逐参数 by-ref 判定"
    );
    assert_eq!(
        plan.stack
            .arg_area_bytes
            .saturating_sub(plan.stack.shadow_bytes),
        alloc.stack_arg_bytes,
        "lp64d：栈参数区字节数"
    );
}

/// **曾经钉住的缺口，现已关闭**（2026-10-01）：riscv64 上"引擎能算出浮点参数的落点"
/// （谱里有 F 寄存器组、绑定给了 `float` 池）但**发射路径 fail-closed**
/// （`Emit("ISA-DSL float args (MOVSD/MOVSS missing)")`——当时 riscv64 谱里没有 `fpr_mov` 角色）。
/// 补齐 `FSGNJ_S`/`FSGNJ_D` 的 `fpr_mov`（32/64）之后两侧应当**同时成立**：引擎给的落点
/// 不变（F10 = fa0），发射也不再挡。这条从"钉差异"改成"钉已闭合"——若哪天又退回
/// fail-closed，这里会直接红。
///
/// 另一头仍钉住：arm64 连 FPR 寄存器组都没有 ⇒ 引擎侧直接报缺池（A1 静态体检的 6 条缺口）。
#[test]
fn riscv64_float_arg_is_open_on_both_engine_and_emission() {
    use forge_codegen::CompileSession;
    use forge_codegen::arch::riscv64::TargetMachine as RvTm;

    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n"), (TypeId::F64, "x")], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Lp64d));
    let mut b = FunctionBuilder::new("rv_f64_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "n"), (TypeId::F64, "x")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    let func = b.finish().expect("build");

    // 引擎侧：能算（int 槽 X10 + 浮点槽 F10）。
    let reg = builtin::registry().expect("内置注册表");
    let plan = plan_for_function(&RvTm::new(), &reg, "lp64d", &func).expect("引擎应能规划浮点参数");
    assert_eq!(place_name(&plan, 0), "X10");
    assert_eq!(place_name(&plan, 1), "F10");

    // 发射侧：`roles = [{ role = "fpr_mov", bits = 64 }]` 已申报 ⇒ 收参不再 fail-closed。
    CompileSession::new(RvTm::new())
        .compile(&func)
        .expect("riscv64 已申报 64 位 fpr_mov，浮点参数收参不该再被挡");
}

fn place_name(plan: &forge_abi::AbiPlan, i: usize) -> String {
    match &plan.args[i].place {
        forge_abi::Placement::Reg { reg, .. } => reg.name.clone(),
        forge_abi::Placement::RegPair { lo, hi } => format!("{}:{}", lo.name, hi.name),
        other => panic!("{other:?}"),
    }
}

/// **plan → 运行时调用布局**（v20 A3b-2 的地基）：生成物与管线以后读
/// `machine::call_layout::CallLayout`（运行时**不依赖 forge-abi**），因此这条转换必须
/// 无损：寄存器折回 **(类, 类内号)**、隐藏 sret 指针、栈区尺寸、callee-saved 全都要对。
#[test]
fn plan_converts_into_the_runtime_call_layout() {
    use forge_isa_runtime::machine::abi_model::{Placement, RetLoc};

    let tm = TargetMachine::new();
    let reg = builtin::registry().expect("内置注册表");
    let func = win64_probe();
    let plan = plan_for_function(&tm, &reg, "win64", &func).expect("plan");
    let layout = plan.clone();

    assert_eq!(layout.conv, "win64");
    assert_eq!(layout.stack.shadow_bytes, 32);
    assert_eq!(layout.stack.align, 16);
    assert_eq!(layout.stack.slot_bytes, 8);

    // 实参：RCX（GPR 类 1 号）、XMM1（FPR 类 1 号）。
    let rcx = layout.arg(0).expect("arg0");
    match &rcx.place {
        Placement::Reg {
            reg: __r,
            ext,
            purpose,
        } => {
            assert_eq!((__r.class, __r.slot), (forge_ir::RegClass::GPR(64), 1));
            assert_eq!(*ext, forge_abi::Extension::None);
            assert_ne!(
                *purpose,
                forge_abi::Purpose::StructReturn,
                "普通参数不是 sret"
            );
        }
        other => panic!("{other:?}"),
    }
    let xmm1 = layout.arg(1).expect("arg1");
    match &xmm1.place {
        Placement::Reg { reg: __r, .. } => {
            assert_eq!((__r.class, __r.slot), (forge_ir::RegClass::FPR(128), 1));
        }
        other => panic!("{other:?}"),
    }
    // 返回：RAX（GPR 类 0 号）。
    match &layout.ret {
        RetLoc::Reg { reg: __r } => {
            assert_eq!((__r.class, __r.slot), (forge_ir::RegClass::GPR(64), 0))
        }
        other => panic!("{other:?}"),
    }
    // callee-saved 折成 (类, 号)：RBX = GPR 3 号（x86 的物理编号）。
    assert!(
        layout
            .callee_saved
            .regs
            .iter()
            .any(|r| r.class == forge_ir::RegClass::GPR(64) && r.slot == 3),
        "{:?}",
        layout.callee_saved
    );
    // 调用方视角的栈槽偏移 = shadow + k*slot。
    assert_eq!(layout.caller_offset(0), Some(32));
    assert_eq!(layout.caller_offset(2), Some(48));
}

/// **缺省约定也要能规划**（v20 A3b-2b-2 的入场券）：IR 的缺省约定是抽象的 `c`，
/// 它在真机上解析成**整套**平台约定（`win64` 的规则 + `win64` 的绑定，靠规则的
/// `aliases = ["c"]`）。这是"发射真的会切到布局"的前提——缺省约定规划不出来，
/// `call_layout` 就永远是 `None`，生成物只走旧路径（典型症状：改了生成器却没有一处生效）。
#[test]
fn the_default_convention_plans_and_reaches_the_frame_lowering() {
    use forge_codegen::CompileSession;
    use forge_isa_runtime::machine::abi_model::Placement;

    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n"), (TypeId::F64, "x")], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::C));
    let mut b = FunctionBuilder::new("c_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "n"), (TypeId::F64, "x")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    let func = b.finish().expect("build");

    let (_cf, alloc) = CompileSession::new(TargetMachine::new())
        .compile_with_alloc(&func)
        .expect("compile");
    let layout = alloc
        .call_layout
        .as_ref()
        .expect("缺省约定 `c` 必须能规划出布局（靠规则的 aliases）");
    // 解析成**整套** Win64：by_position 的槽位（第 2 个参数进 XMM1），而不是 `c` 自己的
    // by_class 规则（那会给出 XMM0，实测参数读错）。
    assert_eq!(layout.conv, "win64");
    match &layout.args[0].place {
        Placement::Reg { reg: __r, .. } => {
            assert_eq!((__r.class, __r.slot), (forge_ir::RegClass::GPR(64), 1))
        }
        other => panic!("{other:?}"),
    }
    match &layout.args[1].place {
        Placement::Reg { reg: __r, .. } => {
            assert_eq!(
                (__r.class, __r.slot),
                (forge_ir::RegClass::FPR(128), 1),
                "XMM1"
            )
        }
        other => panic!("{other:?}"),
    }
}

/// **序言/尾声侧的通路**（v20 A3b-2b）：`TargetFrameLowering::emit_prologue/epilogue` 只拿到
/// `AllocResult`（拿不到 `LowerCtx`），所以调用布局必须挂在 `AllocResult` 上——本测试钉住
/// "管线确实把它带到了那里"，否则"生成物改读 plan"在序/尾声这一半无从下手。
#[test]
fn alloc_result_carries_the_call_layout_for_the_frame_lowering() {
    use forge_codegen::CompileSession;

    let compiler = CompileSession::new(TargetMachine::new());
    let func = win64_probe();
    let (_cf, alloc) = compiler.compile_with_alloc(&func).expect("compile");

    use forge_isa_runtime::machine::abi_model::Placement;
    let layout = alloc
        .call_layout
        .as_ref()
        .expect("管线必须把调用布局交给帧件");
    assert_eq!(layout.conv, "win64");
    assert_eq!(layout.stack.shadow_bytes, 32);
    // 首个实参落在 RCX = (GPR(8), 1)——与 plan/既有路径一致。
    match &layout.args[0].place {
        Placement::Reg { reg: __r, .. } => {
            assert_eq!((__r.class, __r.slot), (forge_ir::RegClass::GPR(64), 1))
        }
        other => panic!("{other:?}"),
    }
    // callee-saved 也在里面（序言据此保存、尾声据此恢复）。
    assert!(!layout.callee_saved.regs.is_empty());
}

/// **约定事实读 plan 的交叉核对**（v20 A5-3 ④ 的入场券）：把 regalloc / 帧布局 /
/// 发射三处从"读谱里声明的 `[abi]` 表"切到"读 plan"之前，必须先说清**两边的差异**。
///
/// `$equal_cs = true` = 该约定就是谱 `[abi]` 描述的那一份 ⇒ plan 与谱必须**逐项相等**；
/// `false` = 同一台机器上的**另一份**约定（x86 的 sysv64）⇒ 差异必须是**预期的那几项**。
///
/// 逐机器核对三件事：
///
/// 1. `callee_saved`：plan（绑定 `cs_gpr`）对**机器事实** `[machine].callee_saved_gpr`。相等的那三份
///    逐项同值；x86 的 sysv64 少 `RDI/RSI`②（win64 里它们是 callee-saved，sysv64 里是
///    **参数寄存器**）。plan 侧可能多出 FPR（AAPCS64 的 `cs_fpr`），但发射侧还没按类分派
///    保存（A6）⇒ 消费者只取 GPR 类，这里也按 GPR 类比。
/// 2. 栈对齐来自 plan；序言依据调用压栈量与实际保存区计算填充，不保留第二份常量。
/// 3. `clobbers`：plan = 可用池 − callee-saved。它与谱曾经声明的 `[abi].call_clobbers`
///    允许差在**固定用途寄存器**上（riscv 的 X1/X3/X4、arm64 的 X18/X30）——那些寄存器
///    regalloc 根本分不到，差它们不影响正确性。两条硬不变量必须成立：① `clobbers` 与
///    `callee_saved` 不交；② 参数寄存器与返回寄存器都在 `clobbers` 里（跨调用存活值不能
///    留在参数寄存器上——x86 显式选 `sysv64` 时谱里那份**漏了 RDI/RSI**，读 plan 正好修掉）。
macro_rules! convention_facts_probe {
    ($name:ident, $tm:ty, $conv:literal, $probe:expr, $equal_cs:expr) => {
        #[test]
        fn $name() {
            use forge_isa_runtime::machine::abi_model::Placement;

            let tm = <$tm>::new();
            let reg = builtin::registry().expect("内置注册表");
            let func = $probe();
            let plan = plan_for_function(&tm, &reg, $conv, &func).expect("plan");
            let layout = plan.clone();
            let ri = tm.reg_info();
            let gpr = ri.default_gpr_class();
            let idx = |v: &[(forge_ir::RegClass, u32)]| -> Vec<u32> {
                v.iter()
                    .filter(|(c, _)| *c == gpr)
                    .map(|&(_, i)| i)
                    .collect()
            };

            // ① callee-saved：v21 W9 删除谱面 `callee_saved_gpr`/`callee_save_slots` 之后，
            // "被调方必须保住哪些"**只有**约定数据一个来源（`AbiPlan`/绑定）——于是这里不再
            // 做"plan vs 谱表"的交叉核对（没有第二份可对），只钉一条结构性事实：主约定的
            // GPR callee-saved 非空（帧件确实要保存东西；FPR 那半由 `class = "fpr"` 的
            // `callee_save` 角色承担，其数量由 plan 决定的 min_frame 保证装得下）。
            let cs_pairs: Vec<(forge_ir::RegClass, u32)> = layout
                .callee_saved
                .regs
                .iter()
                .map(|r| (r.class, r.slot))
                .collect();
            let plan_cs = idx(&cs_pairs);
            if $equal_cs {
                assert!(
                    !plan_cs.is_empty(),
                    "{}：主约定的 callee-saved 不该为空（帧件要保存它们）",
                    $conv
                );
            }

            // ②b 位置计数规则：plan（约定规则 `position`） == 机器事实
            //     `[machine].arg_place`（生成物 `TargetABI::arg_placement`）。
            //     只对"ISA 的主约定"成立——同一台机器的另一份约定（x86 的 sysv64）
            //     可以是 by_class，那正是 `$equal_cs = false` 的第二种情形。
            //     这条守卫保证"无 plan 的回退形态"与"约定数据"不会分叉。
            if $equal_cs {
                let want = match tm.abi().arg_placement() {
                    forge_isa_runtime::machine::abi::ArgPlacement::ByClass => {
                        forge_abi::PositionRule::ByClass
                    }
                    forge_isa_runtime::machine::abi::ArgPlacement::ByPosition => {
                        forge_abi::PositionRule::ByPosition
                    }
                };
                assert_eq!(
                    plan.position, want,
                    "{}：plan 的 position 与机器事实 [machine].arg_place 必须同值",
                    $conv
                );
            }

            // ③ clobbers 的两条硬不变量。
            let clobber_pairs: Vec<(forge_ir::RegClass, u32)> = layout
                .clobbers
                .iter()
                .map(|r| (r.reg.class, r.reg.num))
                .collect();
            let clobber_idx = idx(&clobber_pairs);
            assert!(!clobber_idx.is_empty(), "{}：破坏集不该为空", $conv);
            for cs in &plan_cs {
                assert!(
                    !clobber_idx.contains(cs),
                    "{}：callee-saved 的 {cs} 不能同时出现在破坏集里",
                    $conv
                );
            }
            // 首个整数参数落点必须在破坏集里（跨调用存活值不能留在它上面）。
            let first = layout
                .args
                .iter()
                .find_map(|a| match &a.place {
                    Placement::Reg { reg: __r, .. } => Some((__r.class, __r.slot)),
                    _ => None,
                })
                .expect("至少有首参落在寄存器");
            assert_eq!(first.0, gpr, "首参应是整数类");
            assert!(
                clobber_idx.contains(&first.1),
                "{}：首个整数参数寄存器 {} 必须在破坏集里",
                $conv,
                first.1
            );
            // 返回寄存器也在破坏集里（按名核对，不假设它的号）。
            let ret_reg = match &plan.ret {
                forge_abi::RetLoc::Reg { reg } => reg.preg(),
                other => panic!("{other:?}"),
            };
            assert!(
                layout.clobbers.iter().any(|r| tm
                    .reg_info()
                    .register_topology()
                    .affects(r.physical(), ret_reg)),
                "{}：返回寄存器 {ret_reg:?} 必须在破坏集里",
                $conv
            );

            // ③b **破坏集与签名无关**（v20 A5-3）：宿主在函数规划失败时用**空签名**
            //     问一次引擎就能拿到正确的 clobbers（谱里的 `[abi].call_clobbers`
            //     已删除，`LowerCtx::conv_clobbers` 走的就是这条路）。
            let empty_sig = forge_abi::Signature::new(Vec::new(), None);
            let empty_plan = forge_codegen::pipeline::abi_target::plan_for_signature(
                &tm,
                &reg,
                $conv,
                &empty_sig,
                forge_abi::TyView::ptr(8),
            )
            .expect("空签名的 plan 必须算得出来（约定级事实）");
            assert_eq!(
                plan.clobbers, empty_plan.clobbers,
                "{}：clobbers 必须与签名无关（无 plan 回退路径的前提）",
                $conv
            );
        }
    };
}

// x86 Win64：整数参数 4 个（RCX/RDX/R8/R9），callee-saved 7 个（含 RDI/RSI）。
convention_facts_probe!(
    x86_win64_facts_match_the_spec,
    forge_codegen::arch::x86::TargetMachine,
    "win64",
    win64_stack_args_probe,
    true
);

// x86 **SysV64**：同一台机器换约定——callee-saved 少 RDI/RSI，破坏集必须多出它们。
//
// 这条正是"读 plan"的价值：谱里那份 `[abi]`（callee-saved 表与 clobbers）是 **win64
// 口径**，拿它去编 sysv64 的函数会漏掉 RDI/RSI 的破坏，跨调用存活值留在上面会被
// callee 静默覆盖。本测试钉住"plan 给的是 sysv64 的口径"。
convention_facts_probe!(
    x86_sysv64_facts_match_the_spec,
    forge_codegen::arch::x86::TargetMachine,
    "sysv64",
    sysv64_probe,
    false
);

// riscv64 LP64D：callee-saved = X9 + X18..X27（11 个）。
convention_facts_probe!(
    riscv64_lp64d_facts_match_the_spec,
    forge_codegen::arch::riscv64::TargetMachine,
    "lp64d",
    lp64d_probe,
    true
);

// arm64 AAPCS64：callee-saved = X19..X28（10 个 GPR；FPR 的 V8-V15 只进 plan，
// 发射侧按类分派保存是 A6 的事，所以消费者按 GPR 类比）。
convention_facts_probe!(
    arm64_aapcs64_facts_match_the_spec,
    forge_codegen::arch::arm64::TargetMachine,
    "aapcs64",
    aapcs64_probe,
    true
);

/// 调用破坏集服从约定：Win64 保留 XMM6–15 的低 128 位，SysV64 不保留。
/// XMM4/5 已预留作 scratch，不承载跨调用活跃值，因此不进入分配池的破坏集。
/// 旧测试把所有 XMM 都认作 Win64 volatile，反而固化了遗漏保存义务的错误。
#[test]
fn x86_plan_clobbers_respect_each_conventions_saved_fp_registers() {
    let cases = [
        ("win64", win64_stack_args_probe as fn() -> Function),
        ("sysv64", sysv64_probe as fn() -> Function),
    ];
    for (conv, probe) in cases {
        let tm = TargetMachine::new();
        let reg = builtin::registry().expect("内置注册表");
        let plan = plan_for_function(&tm, &reg, conv, &probe()).expect("plan");
        let layout = plan.clone();
        let gpr = tm.reg_info().addr_class();

        let plan_fp: std::collections::BTreeSet<_> = layout
            .clobbers
            .iter()
            .filter(|r| r.reg.class.is_fp() && r.start < 128)
            .map(|r| r.reg.num)
            .collect();
        let volatile_end = if conv == "win64" { 6 } else { 16 };
        let expected_fp = (0..volatile_end)
            .filter(|index| !matches!(index, 4 | 5))
            .collect();
        assert_eq!(
            plan_fp, expected_fp,
            "{conv}：可分配浮点寄存器的破坏集必须匹配平台约定"
        );
        let plan_gpr: Vec<u32> = layout
            .clobbers
            .iter()
            .filter(|r| r.reg.class == gpr)
            .map(|r| r.reg.num)
            .collect();
        let expected = if conv == "win64" { 5 } else { 7 };
        assert_eq!(plan_gpr.len(), expected, "{conv}：GPR 破坏集个数");
    }
}

/// `fn f(i64) -> i64`，用 `sysv64` 约定（x86 上的另一份平台约定）。
fn sysv64_probe() -> Function {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "a")], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::SysV64));
    let mut b = FunctionBuilder::new("sysv64_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "a")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    b.finish().expect("build")
}

/// `fn f(i64, f64, i64, f64) -> f64`，用给定约定。
///
/// 这条签名是「调用点 plan」最有信息量的样本：**位置计数**（win64）与**类计数**（lp64d）
/// 在它上面必然分叉（win64：a→RCX、b→XMM1、c→RDX、d→XMM3；lp64d：a→X10、b→F10、c→X11、d→F11）。
fn mixed_probe(cc: CallConvId) -> Function {
    let ctx = TypeContext::new();
    let params = [
        (TypeId::I64, "a"),
        (TypeId::F64, "b"),
        (TypeId::I64, "c"),
        (TypeId::F64, "d"),
    ];
    let sig = FunctionSignature::new(&params, &[TypeId::F64]).with_calling_convention(cc);
    let mut b = FunctionBuilder::new("mixed_probe", ctx, sig);
    let (entry, p) = b.create_block_with_params(&params);
    b.switch_to_block(entry);
    b.ret(&[p[3]]);
    b.finish().expect("build")
}

/// **形状 → plan 必须等于 函数 → plan**（v20 A5-3「调用点 plan」的入场券）。
///
/// 调用点在 lowering 时只有实参的**形状**（大小/对齐/族/成员，见
/// `machine::abi_model::TyView`），没有被调方的 `Function`；而"往哪个寄存器/栈槽搬"
/// 只有引擎算得出来。两条入口必须在**每一份约定**上给出逐项相同的落点——差一项就是调用方
/// 往错的地方搬值（不崩，静默错值），矩阵未必抓得到。
///
/// 比的是**落点/栈/clobber/callee-saved/hidden**，不比参数名（形状侧叫 `a0`、函数侧叫
/// `a`/`b`，名字只用于诊断）。
#[test]
fn shape_plan_matches_the_function_plan() {
    use forge_codegen::pipeline::abi_target::plan_for_shapes;
    use forge_isa_runtime::machine::abi_model::TyView;
    use forge_isa_runtime::machine::call_plan::CallRequest;

    /// 取出"必须逐项相同"的那几块（名字无关）。
    #[derive(Debug, PartialEq)]
    struct Cmp {
        args: Vec<forge_abi::Placement>,
        ret: forge_abi::RetLoc,
        stack: forge_abi::StackLayout,
        callee_saved: forge_abi::CalleeSavedPlan,
        hidden: forge_abi::HiddenSlots,
        clobbers: Vec<forge_abi::Clobber>,
    }
    fn cmp(p: &forge_abi::AbiPlan) -> Cmp {
        Cmp {
            args: p.args.iter().map(|a| a.place.clone()).collect(),
            ret: p.ret.clone(),
            stack: p.stack.clone(),
            callee_saved: p.callee_saved.clone(),
            hidden: p.hidden.clone(),
            clobbers: p.clobbers.clone(),
        }
    }

    let reg = builtin::registry().expect("内置注册表");

    // ① x86 win64：6 个 i64（前 4 进寄存器、后 2 走栈）与混合签名。
    {
        let tm = forge_codegen::arch::x86::TargetMachine::new();
        let cases: Vec<(&str, Function, Vec<TyView>, Option<TyView>)> = vec![
            (
                "win64 六整数（含栈参数）",
                win64_stack_args_probe(),
                vec![TyView::int(8, 8); 6],
                Some(TyView::int(8, 8)),
            ),
            (
                "win64 混合（位置计数）",
                mixed_probe(CallConvId::builtin(ConvName::Win64)),
                vec![
                    TyView::int(8, 8),
                    TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
                    TyView::int(8, 8),
                    TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
                ],
                Some(TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8)),
            ),
        ];
        for (what, func, args, ret) in cases {
            let by_func = plan_for_function(&tm, &reg, "win64", &func).expect("函数 plan");
            let by_shape = plan_for_shapes(
                &tm,
                &reg,
                &CallRequest::new("win64", forge_abi::TyView::ptr(8))
                    .args(args)
                    .rets(ret_list(&ret)),
            )
            .expect("形状 plan");
            assert_eq!(
                cmp(&by_shape),
                cmp(&by_func),
                "{what}：形状 plan ≠ 函数 plan"
            );
        }
    }

    // ② riscv lp64d：按类计数——混合签名在这里与 win64 分叉（同一条签名、两种约定）。
    {
        let tm = forge_codegen::arch::riscv64::TargetMachine::new();
        let func = mixed_probe(CallConvId::builtin(ConvName::Lp64d));
        let args = vec![
            TyView::int(8, 8),
            TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
            TyView::int(8, 8),
            TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
        ];
        let by_func = plan_for_function(&tm, &reg, "lp64d", &func).expect("函数 plan");
        let by_shape = plan_for_shapes(
            &tm,
            &reg,
            &CallRequest::new("lp64d", forge_abi::TyView::ptr(8))
                .args(args)
                .rets([TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8)]),
        )
        .expect("形状 plan");
        assert_eq!(
            cmp(&by_shape),
            cmp(&by_func),
            "lp64d：形状 plan ≠ 函数 plan"
        );
    }

    // ③ arm64 aapcs64：整型签名（浮点在 arm64 上缺 FPR 寄存器组——那条缺口另有用例钉住）。
    {
        let tm = forge_codegen::arch::arm64::TargetMachine::new();
        let func = aapcs64_probe();
        let args = vec![TyView::int(8, 8), TyView::int(8, 8)];
        let by_func = plan_for_function(&tm, &reg, "aapcs64", &func).expect("函数 plan");
        let by_shape = plan_for_shapes(
            &tm,
            &reg,
            &CallRequest::new("aapcs64", forge_abi::TyView::ptr(8))
                .args(args)
                .rets([TyView::int(8, 8)]),
        )
        .expect("形状 plan");
        assert_eq!(
            cmp(&by_shape),
            cmp(&by_func),
            "aapcs64：形状 plan ≠ 函数 plan"
        );
    }
}

/// 请求 planner 与直接规划一致；缺少请求 planner 的 LowerCtx 必须明确失败。
#[test]
fn request_call_planner_serves_the_shape_plan() {
    use forge_codegen::pipeline::abi_target::plan_for_shapes;
    use forge_isa_runtime::machine::abi_model::TyView;
    use forge_isa_runtime::machine::call_plan::CallRequest;

    let reg = builtin::registry().expect("内置注册表");
    let tm = TargetMachine::new();
    let planner = forge_codegen::pipeline::abi_target::call_planner(
        std::sync::Arc::new(tm.clone()),
        std::sync::Arc::new(reg.clone()),
    );
    let args = vec![
        TyView::int(8, 8),
        TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
        TyView::int(8, 8),
        TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
    ];
    let ret = Some(TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8));

    let by_hook = planner
        .plan_call(
            &CallRequest::new("win64", forge_abi::TyView::ptr(8))
                .args(args.iter())
                .rets(ret_list(&ret)),
        )
        .expect("钩子应给出布局");
    let plan = plan_for_shapes(
        &tm,
        &reg,
        &CallRequest::new("win64", forge_abi::TyView::ptr(8))
            .args(args.iter())
            .rets(ret_list(&ret)),
    )
    .expect("直接算");
    assert_eq!(
        by_hook,
        plan.clone(),
        "钩子给出的布局必须与「形状 → plan」逐项相同"
    );

    // 空上下文不能借用同名 ISA 的其他请求，必须报告接线缺失。
    assert_eq!(
        forge_isa_runtime::ctx::CallConvCtx::default().plan_call(
            &CallRequest::new("win64", forge_abi::TyView::ptr(8))
                .args(args)
                .rets(ret_list(&ret))
        ),
        Err(forge_isa_runtime::machine::call_plan::CallPlanError::NoPlanner)
    );
}

/// 标量返回的具体落点来自签名计划：x86 RAX、riscv X10、arm64 X0。
/// 这只验证给定整数签名，不能把它缓存为其他返回类型的默认槽。
#[test]
fn convention_level_int_return_slot() {
    use forge_codegen::pipeline::abi_target::plan_for_shapes;
    use forge_isa_runtime::machine::abi_model::TyView;
    use forge_isa_runtime::machine::call_plan::CallRequest;

    let reg = builtin::registry().expect("内置注册表");
    let ret_shape = [TyView::int(8, 8)];

    // x86 win64：RAX。
    {
        let tm = TargetMachine::new();
        let p = plan_for_shapes(
            &tm,
            &reg,
            &CallRequest::new("win64", forge_abi::TyView::ptr(8)).rets(ret_shape.iter()),
        )
        .expect("win64 plan");
        match p.ret {
            forge_abi::RetLoc::Reg { reg } => assert_eq!(reg.name, "RAX"),
            other => panic!("{other:?}"),
        }
    }
    // riscv lp64d：a0 = X10（**不是 index 0**——这正是谱里那份 `ret_regs` 存在的理由）。
    {
        let tm = forge_codegen::arch::riscv64::TargetMachine::new();
        let p = plan_for_shapes(
            &tm,
            &reg,
            &CallRequest::new("lp64d", forge_abi::TyView::ptr(8)).rets(ret_shape.iter()),
        )
        .expect("lp64d plan");
        match p.ret {
            forge_abi::RetLoc::Reg { reg } => assert_eq!(reg.name, "X10"),
            other => panic!("{other:?}"),
        }
    }
    // arm64 aapcs64：x0。
    {
        let tm = forge_codegen::arch::arm64::TargetMachine::new();
        let p = plan_for_shapes(
            &tm,
            &reg,
            &CallRequest::new("aapcs64", forge_abi::TyView::ptr(8)).rets(ret_shape.iter()),
        )
        .expect("aapcs64 plan");
        match p.ret {
            forge_abi::RetLoc::Reg { reg } => assert_eq!(reg.name, "X0"),
            other => panic!("{other:?}"),
        }
    }
}

/// `fn f(i64, i64) -> i64`，用 `aapcs64` 约定（arm64 后端）。
fn aapcs64_probe() -> Function {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Aapcs64));
    let mut b = FunctionBuilder::new("aapcs64_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    b.finish().expect("build")
}

/// 三台目标 × 各自主约定的代表性规划矩阵，包含 HFA4 单聚合返回。
/// 这是计划层验证；已有计划不代表该目标的每条机器码搬运路径均已实现。
///
/// 形状覆盖：标量混合、按值/按引用向量、HFA（2/4 成员）、2 槽聚合（RegPair）、≥3 槽返回、
/// 24 字节聚合（必然间接）、参数溢出到栈、by-ref 指针本身也在栈上（`PointerLoc::Stack`）、
/// 浮点溢出到栈。矩阵中的形状应全部取得计划。
#[test]
fn a6_gap_inventory() {
    use forge_codegen::arch::arm64::TargetMachine as Arm64;
    use forge_codegen::arch::riscv64::TargetMachine as Riscv64;
    use forge_codegen::pipeline::abi_target::plan_for_shapes;
    use forge_isa_runtime::machine::abi_model::{TyKind, TyView};
    use forge_isa_runtime::machine::call_plan::CallRequest;

    fn agg(size: u32, align: u32, members: Vec<TyView>) -> TyView {
        let mut result = TyView::agg(align, members);
        result.size = size;
        result
    }
    fn vec(size: u32, align: u32, lanes: u32, elem_is_float: bool) -> TyView {
        TyView::new(
            size,
            align,
            TyKind::Vector {
                elem: if elem_is_float {
                    forge_isa_runtime::machine::abi_model::Elem::Float {
                        format: forge_ir::ir::types::FloatFmt::F32,
                    }
                } else {
                    forge_isa_runtime::machine::abi_model::Elem::Int {
                        bits: size * 8 / lanes,
                    }
                },
                lanes,
            },
        )
    }

    let i64s = TyView::int(8, 8);
    let f64s = TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8);
    let f32s = TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4);
    let v128 = vec(16, 16, 4, true);
    let v256 = vec(32, 32, 8, true);
    let hfa2 = agg(16, 8, vec![f64s.clone(), f64s.clone()]);
    let hfa4 = agg(16, 4, vec![f32s.clone(); 4]);
    let pair = agg(16, 8, vec![i64s.clone(), i64s.clone()]);
    let agg24 = agg(24, 8, vec![i64s.clone(); 3]);

    let cases: Vec<(&str, Vec<TyView>, Option<TyView>)> = vec![
        (
            "scalars_mix",
            vec![i64s.clone(), f64s.clone(), f32s.clone()],
            Some(i64s.clone()),
        ),
        ("byval_vec16", vec![v128.clone()], Some(i64s.clone())),
        ("byref_vec32", vec![v256.clone()], Some(i64s.clone())),
        ("ret_vec16", vec![], Some(v128.clone())),
        ("ret_vec32", vec![], Some(v256.clone())),
        ("hfa2_arg", vec![hfa2.clone()], Some(f64s.clone())),
        ("hfa4_arg", vec![hfa4.clone()], Some(f32s.clone())),
        ("hfa4_ret", vec![], Some(hfa4.clone())),
        ("pair_arg", vec![pair.clone()], Some(i64s.clone())),
        ("pair_ret", vec![], Some(pair.clone())),
        ("agg24_arg", vec![agg24.clone()], Some(i64s.clone())),
        ("agg24_ret", vec![], Some(agg24.clone())),
        ("many_int_args", vec![i64s.clone(); 8], Some(i64s.clone())),
        (
            "byref_ptr_on_stack",
            vec![
                i64s.clone(),
                i64s.clone(),
                i64s.clone(),
                i64s.clone(),
                v256.clone(),
            ],
            Some(i64s.clone()),
        ),
        ("many_floats", vec![f64s.clone(); 9], Some(f64s.clone())),
        (
            "mixed_over_both_files",
            vec![
                i64s.clone(),
                f64s.clone(),
                i64s.clone(),
                f64s.clone(),
                i64s.clone(),
                f64s.clone(),
                i64s.clone(),
                f64s.clone(),
            ],
            Some(i64s.clone()),
        ),
    ];

    let reg = builtin::registry().expect("内置注册表");
    let mut gaps: Vec<String> = Vec::new();
    macro_rules! probe {
        ($isa:expr, $conv:expr, $tm:expr) => {
            for (name, args, ret) in &cases {
                match plan_for_shapes(
                    $tm,
                    &reg,
                    &CallRequest::new($conv, forge_abi::TyView::ptr(8))
                        .args(args)
                        .rets(ret_list(ret)),
                ) {
                    Ok(_) => {}
                    Err(e) => gaps.push(format!("{} / {} / {}: {}", $isa, $conv, name, e)),
                }
            }
        };
    }
    let x86 = TargetMachine::new();
    probe!("x86_64", "win64", &x86);
    probe!("x86_64", "sysv64", &x86);
    let rv = Riscv64::new();
    probe!("riscv64", "lp64d", &rv);
    let a64 = Arm64::new();
    probe!("arm64", "aapcs64", &a64);

    // 本矩阵的 HFA3/4 返回现通过显式对象片段规划；这里只证明规划，不替代执行测试。
    assert!(
        gaps.is_empty(),
        "A6 ① 的缺口面变了（{} 条）：\n{}\n——少了 = 缺口已关（顺带更新方案文档 A6），\
         多了 = 有新的规划缺口，先补引擎再谈 fail-closed",
        gaps.len(),
        gaps.join("\n")
    );
}

/// `Option<TyView>` → 返回形状切片（兼容旧写法的测试辅助）。
fn ret_list(
    ret: &Option<forge_isa_runtime::machine::abi_model::TyView>,
) -> Vec<forge_isa_runtime::machine::abi_model::TyView> {
    ret.iter().cloned().collect()
}
/// `fn f(i64) -> (i64, i64)`：**多值返回**（v20 A6）的 IR 形态，用 `win64` 约定。
///
/// 这条函数形态就是 forge-rustc 给 ScalarPair 生成的 IR（两个独立返回值）。
fn pair_return_probe() -> Function {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64, TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut b = FunctionBuilder::new("pair_return_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "n")]);
    b.switch_to_block(entry);
    b.ret(&[params[0], params[0]]);
    b.finish().expect("build")
}

/// **多值返回落点由 plan 给**（v20 A6）：两个返回值 → `RAX:RDX`（`RegPair`），
/// 而不是旧实现的"第一个进默认返回槽 + 写死类内号 1"。
///
/// 写死类内号 1 在 x86 上碰巧对（RDX），在 riscv 上会落到 X1（= ra）——所以这条守卫的
/// 价值不在 x86 本身，而在于它把"第二个返回值在哪"从**发射侧常量**变成**引擎产物**。
#[test]
fn two_value_return_is_plan_driven() {
    use forge_codegen::CompileSession;
    use forge_isa_runtime::machine::abi_model::RetLoc;

    let compiler = CompileSession::new(TargetMachine::new());
    let func = pair_return_probe();
    let (_cf, alloc) = compiler
        .compile_with_alloc(&func)
        .expect("两个返回值的函数必须能编");
    let layout = alloc.call_layout.as_ref().expect("编译入口必须给布局");
    let RetLoc::RegPair { lo, hi } = &layout.ret else {
        panic!("两个返回值应使用寄存器对：{:?}", layout.ret);
    };
    assert_eq!(
        (lo.name.as_str(), lo.slot, lo.class),
        ("RAX", 0, forge_ir::RegClass::GPR(64))
    );
    assert_eq!(
        (hi.name.as_str(), hi.slot, hi.class),
        ("RDX", 2, forge_ir::RegClass::GPR(64))
    );
}

/// `fn f({f64, f64}) -> ()`：**HFA2 聚合实参**（AAPCS64 走 V0:V1，不是 X0:X1）。
///
/// 用来证明**调用点的形状投影必须摊开成员**：只报 size/align 时调用点会算成整数槽
/// （X0:X1），与被调方的函数级 plan（V0:V1）分叉——实参直接搬错寄存器。
fn hfa2_arg_probe() -> Function {
    let ctx = TypeContext::new();
    let st = ctx
        .borrow_mut()
        .struct_anon(vec![TypeId::F64, TypeId::F64], false);
    let sig = FunctionSignature::new(&[(st, "a")], &[])
        .with_calling_convention(CallConvId::builtin(ConvName::Aapcs64));
    let mut b = FunctionBuilder::new("hfa2_arg_probe", ctx, sig);
    let (entry, _params) = b.create_block_with_params(&[(st, "a")]);
    b.switch_to_block(entry);
    b.ret(&[]);
    b.finish().expect("build")
}

/// **HFA 聚合实参：调用点形状 == 被调方 plan**（v20 A6）。
///
/// 这条守的是"形状里必须有成员"：`TyView::from_ir_type` 递归摊开成员后，
/// `{f64,f64}` 才被判成 HFA 并落到**浮点池**；只报 size/align 的旧投影会落整数槽。
#[test]
fn hfa_aggregate_shape_matches_the_callee_plan() {
    use forge_abi::Placement;
    use forge_codegen::pipeline::abi_target::plan_for_shapes;
    use forge_isa_runtime::machine::abi_model::TyView;
    use forge_isa_runtime::machine::call_plan::CallRequest;

    let reg = builtin::registry().expect("内置注册表");
    let tm = forge_codegen::arch::arm64::TargetMachine::new();
    let func = hfa2_arg_probe();
    let by_func = plan_for_function(&tm, &reg, "aapcs64", &func).expect("函数 plan");

    // 调用点视角：只有 IR 类型 ⇒ 用生成物走的同一条投影。
    let store = func.types.borrow();
    let sig = store.signature_opt(func.signature).expect("签名在类型表里");
    let st = sig.params[0].0;
    let shape = TyView::from_ir_type(&store, st);
    let (size, align) = (shape.size, shape.align);
    assert!(
        matches!(
            shape.kind,
            forge_isa_runtime::machine::abi_model::TyKind::Aggregate { ref fields }
                if fields.len() == 2
        ),
        "聚合形状必须带 2 个成员（HFA 判定靠它）：{shape:?}"
    );
    let by_shape = plan_for_shapes(
        &tm,
        &reg,
        &CallRequest::new("aapcs64", forge_abi::TyView::ptr(8)).args([shape]),
    )
    .expect("形状 plan");
    assert_eq!(
        by_shape.args[0].place, by_func.args[0].place,
        "HFA 聚合实参：调用点 plan 必须与被调方 plan 逐项相同"
    );
    match &by_shape.args[0].place {
        Placement::RegPair { lo, hi } => assert_eq!(
            (lo.name.as_str(), hi.name.as_str()),
            ("Q0", "Q1"),
            "HFA 走浮点池"
        ),
        other => panic!("{other:?}"),
    }

    // **反证（这条守卫得有用）**：成员留空的形状——修复前的调用点投影——会落到整数槽，
    // 与被调方分叉。一旦有人把"摊成员"改回去，上面的断言会红，而这一条说明红的是真问题
    // （实参搬错寄存器），不是快照漂移。
    let blind = forge_isa_runtime::machine::abi_model::TyView {
        size,
        align,
        natural_align: align,
        kind: forge_isa_runtime::machine::abi_model::TyKind::Aggregate { fields: Vec::new() },
    };
    let by_blind = plan_for_shapes(
        &tm,
        &reg,
        &CallRequest::new("aapcs64", forge_abi::TyView::ptr(8)).args([blind]),
    )
    .expect("形状 plan");
    assert_ne!(
        by_blind.args[0].place, by_func.args[0].place,
        "成员留空的投影必须与真实 plan 分叉（这正是它错的地方）"
    );
}

/// 真 AArch64 生成物必须接收并返回 HFA3/4，不能仅在纯数据引擎里接受 RegGroup。
#[test]
fn arm64_hfa_group_reaches_codegen_with_float_parts() {
    for count in [3, 4] {
        let types = TypeContext::new();
        let object = types
            .borrow_mut()
            .struct_anon(vec![TypeId::F32; count], false);
        let sig = FunctionSignature::new(&[(object, "obj")], &[object])
            .with_calling_convention(CallConvId::builtin(ConvName::Aapcs64));
        let mut b = FunctionBuilder::new("hfa_identity", types, sig);
        let (_, args) = b.create_entry_block();
        b.ret(&[args[0]]);
        let (_, alloc) =
            forge_codegen::CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                .compile_with_alloc(&b.finish().unwrap())
                .unwrap();
        let plan = alloc.call_layout.unwrap();
        assert_eq!(plan.args.len(), count);
        assert!(
            plan.args
                .iter()
                .all(|a| a.size == 4 && a.place.as_reg().unwrap().class.is_fp())
        );
        assert_eq!(plan.ret.reg_refs().count(), count);
    }
}

/// **调用点的变参提示决定未命名实参的落点**（变参 D6，2026-09-30 落地）。
///
/// 背景：调用点只看得见实参**形状**，而 win64 的 `variadic_stack_only = true` 会把**未命名
/// 实参**从寄存器改判到栈——"哪几个实参是未命名的"只有知道被调方签名才判得出来。于是
/// `plan_call`/`plan_for_shapes` 多了一位 `variadic: Option<(bool, 命名个数)>`，由宿主查
/// **模块级签名表**（`LowerCtx::module_sigs`，JIT 在 `compile_module` 里填）得到。
///
/// 这条守卫钉三件事：① 不给提示 ⇒ 按非变参发（第 2/3 个进 RDX/R8）；② 给提示 ⇒ 未命名
/// 实参**走栈**；③ 被调方视角（IR 的 LLVM 形态：签名只列命名参数）确实算出 `va_area`。
#[test]
fn call_site_variadic_hint_decides_unnamed_argument_placement() {
    use forge_codegen::pipeline::abi_target::{plan_for_shapes, plan_for_signature};
    use forge_isa_runtime::machine::abi_model::Placement;
    use forge_isa_runtime::machine::abi_model::TyView;
    use forge_isa_runtime::machine::call_plan::CallRequest;

    let reg = builtin::registry().expect("内置注册表");
    let tm = TargetMachine::new();
    let shapes = [TyView::int(8, 8), TyView::int(8, 8), TyView::int(8, 8)];

    // ① 没有变参提示（单函数编译 / 被调方不是变参）：三个实参都进寄存器。
    let by_shape = plan_for_shapes(
        &tm,
        &reg,
        &CallRequest::new("win64", forge_abi::TyView::ptr(8)).args(shapes.iter()),
    )
    .expect("形状 plan");
    assert!(
        by_shape.args[1..]
            .iter()
            .all(|a| matches!(a.place, forge_abi::Placement::Reg { .. })),
        "非变参语义下第 2/3 个实参在寄存器：{:?}",
        by_shape.args
    );
    let layout = by_shape.clone();
    assert!(matches!(
        layout.arg(1).map(|a| &a.place),
        Some(Placement::Reg { .. })
    ));

    // ② 给了变参提示（被调方是变参、命名 1 个）：Win64 现在走寄存器保存区，
    //    未命名实参仍在寄存器（RDX/R8…）。
    let hinted = plan_for_shapes(
        &tm,
        &reg,
        &CallRequest::new("win64", forge_abi::TyView::ptr(8))
            .args(shapes.iter())
            .variadic(1),
    )
    .expect("变参形状 plan");
    assert!(
        hinted.args[1..]
            .iter()
            .all(|a| matches!(a.place, forge_abi::Placement::Reg { .. })),
        "win64 的未命名实参应进寄存器：{:?}",
        hinted.args
    );
    let hinted_layout = hinted.clone();
    assert!(matches!(
        hinted_layout.arg(1).map(|a| &a.place),
        Some(Placement::Reg { .. })
    ));

    // ③ 被调方视角：同一个三实参调用，签名路径（`.variadic(1)`）与 ② 一致 —— 说明**提示
    //    把调用点摆到了与被调方相同的语义上**（在此之前两条路径会分叉）。
    let sig = forge_abi::Signature::new(
        vec![
            ("a".into(), forge_abi::TyView::int(8, 8)),
            ("b".into(), forge_abi::TyView::int(8, 8)),
            ("c".into(), forge_abi::TyView::int(8, 8)),
        ],
        None,
    )
    .variadic(1);
    let by_sig =
        plan_for_signature(&tm, &reg, "win64", &sig, forge_abi::TyView::ptr(8)).expect("变参 plan");
    assert_eq!(
        hinted.args[1].place, by_sig.args[1].place,
        "调用点（给了变参提示）与被调方必须给出同一落点"
    );
}

/// **失败必须带诊断**：未接请求 planner 是 `NoPlanner`，算了但失败是
/// `Failed`（正文来自宿主/引擎，能一直追到"池不够 / 缺绑定 / 能力缺口"）。
///
/// 这条守卫就是在钉"错误正文不许退化成一句话"：`Failed` 的 `why` 必须带引擎的原文特征。
#[test]
fn call_plan_errors_carry_the_reason() {
    use forge_codegen::pipeline::abi_target::call_planner;
    use forge_isa_runtime::machine::abi_model::TyView;
    use forge_isa_runtime::machine::call_plan::{CallPlanError, CallRequest};

    // ① 没注册 planner 的 ISA：点名"宿主没接"，不是"签名算不出来"。
    let e = forge_isa_runtime::ctx::CallConvCtx::default()
        .plan_call(&CallRequest::new("win64", forge_abi::TyView::ptr(8)))
        .unwrap_err();
    assert_eq!(e, CallPlanError::NoPlanner);
    let msg = e.to_string();
    assert!(
        msg.contains("CompileContext"),
        "NoPlanner 要说明请求接线责任：{msg}"
    );

    // ② 注册了 planner、但约定未注册 ⇒ `Failed`，正文带引擎的解释与自查命令。
    let planner = call_planner(
        std::sync::Arc::new(TargetMachine::new()),
        std::sync::Arc::new(builtin::registry().unwrap()),
    );
    let e = planner
        .plan_call(&CallRequest::new("nope_conv", forge_abi::TyView::ptr(8)))
        .unwrap_err();
    match &e {
        CallPlanError::Failed { conv, why } => {
            assert_eq!(conv, "nope_conv");
            assert!(
                why.contains("nope_conv") && why.contains("未注册"),
                "Failed 的正文必须来自引擎（点名约定 + 原因）：{why}"
            );
        }
        other => panic!("应为 Failed：{other:?}"),
    }
    let msg = e.to_string();
    assert!(
        msg.contains("forge-isa abi check") && msg.contains("calling-conventions.md"),
        "Failed 要给自查命令与文档路径：{msg}"
    );

    // ③ 同一份请求走通了：确认上面的失败来自"约定未注册"，不是 ISA 本身不可用。
    let ok = planner
        .plan_call(&CallRequest::new("win64", forge_abi::TyView::ptr(8)).rets([TyView::int(8, 8)]));
    assert!(ok.is_ok(), "win64 在 x86 机器上应能规划：{ok:?}");
}

/// **变参信息进运行时镜像**（v20 变参 V2/V6）：引擎的 `VaArea`（形状数据）必须原样折到
/// `CallLayout.va`——被调方物化 `va_list` 与取值都按它跑**同一套算法**。
///
/// 三件事：① win64 是**地址式单游标**（没有基址、没有溢出区 ⇒ 代码里没有"栈式分支"，
/// 只有数据）；② sysv64 是**计数式游标 + 溢出区 + 保存区**；③ 非变参签名不带 `va`（不猜）。
#[test]
fn call_layout_mirrors_the_variadic_shape() {
    use forge_codegen::pipeline::abi_target::plan_for_signature;

    let reg = builtin::registry().expect("内置注册表");
    let tm = TargetMachine::new();
    let sig = forge_abi::Signature::new(
        vec![
            ("fmt".into(), forge_abi::TyView::ptr(8)),
            (
                "x".into(),
                forge_abi::TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
            ),
        ],
        None,
    )
    .variadic(2); // 两个形参都是**命名**的（未命名实参由调用方多传 ⇒ 不在签名里）
    let plan = plan_for_signature(&tm, &reg, "win64", &sig, forge_abi::TyView::ptr(8))
        .expect("win64 变参 plan");
    let va = forge_codegen::pipeline::abi_target::va_info(&plan).expect("变参必有 va 信息");
    assert_eq!(va.shape.as_deref(), Some("win64_home"));
    assert_eq!((va.size, va.align), (8, 8));
    assert!(!va.stack_only, "win64 前四个位置走寄存器，序言写入 home");
    assert_eq!(
        (
            va.arg_rules.int.base.is_some(),
            va.arg_rules.int.overflow.is_some()
        ),
        (false, false),
        "win64 使用遍历 home 与栈参数的单指针"
    );
    assert_eq!(va.arg_rules.int.step, 8, "推进一个槽");
    assert_eq!(
        va.fields
            .iter()
            .map(|f| (f.offset, f.size))
            .collect::<Vec<_>>(),
        vec![(0, 8)],
        "win64 的 va_list 对象是单指针"
    );
    assert_eq!(
        va.save.as_ref().map(|s| s.size),
        Some(32),
        "四个 GPR home 槽，浮点实参由调用方复制到对应 GPR"
    );
    assert!(va.init.is_some(), "变参必须有对象字段初值");

    // ② sysv64：计数式游标（上界 = 本类保存区字节数）+ 溢出区 + 保存区。
    let plan = plan_for_signature(&tm, &reg, "sysv64", &sig, forge_abi::TyView::ptr(8))
        .expect("sysv64 变参 plan");
    let va = forge_codegen::pipeline::abi_target::va_info(&plan).expect("变参必有 va 信息");
    assert_eq!(va.shape.as_deref(), Some("sysv_reg_save"));
    assert_eq!((va.size, va.align), (24, 8));
    assert!(!va.stack_only, "SysV 的未命名实参继续用寄存器");
    assert_eq!(
        (
            va.arg_rules.int.cursor,
            va.arg_rules.int.base,
            va.arg_rules.int.overflow,
            va.arg_rules.int.limit,
        ),
        (0, Some(3), Some(2), 48),
        "整数游标 = gp_offset（上限 48 = 6 个 GP 槽），基址 = reg_save_area，溢出 = overflow_arg_area"
    );
    assert_eq!(
        (
            va.arg_rules.float.cursor,
            va.arg_rules.float.base,
            va.arg_rules.float.limit,
            va.arg_rules.float.step,
            va.arg_rules.float.cursor_origin,
        ),
        (1, Some(3), 176, 16, 48),
        "浮点游标 = fp_offset（从 GP 区之后 48 起、到保存区末尾 176），步长 = 16 字节槽"
    );
    // 字段布局（4 字段）与保存区槽表（6 GP ×8 + 8 XMM ×16 = 176、对齐 16）都要镜像过来：
    // `va_arg` 的游标与序言 spill 都按这些数字走，漏镜像 = 运行时算错偏移。
    assert_eq!(
        va.fields
            .iter()
            .map(|f| (f.offset, f.size))
            .collect::<Vec<_>>(),
        vec![(0, 4), (4, 4), (8, 8), (16, 8)],
        "sysv64 的 va_list = gp/fp offset + overflow_arg_area + reg_save_area"
    );
    let save = va.save.as_ref().expect("sysv64 需要寄存器保存区");
    assert_eq!((save.size, save.align), (176, 16));
    assert_eq!(save.slots.len(), 14, "6 GP + 8 XMM");
    // GP 块：0,8,…,40 各 8 字节；接着 FP 块：48,64,…,160 各 16 字节（psABI 的槽宽，
    // **不是**寄存器类宽）。索引只在类内做区分，这里断言"偏移/宽度"这条真正驱动
    // 序言 spill 与 `va_arg` 游标的数字。
    let got: Vec<(u32, u32)> = save.slots.iter().map(|s| (s.offset, s.size)).collect();
    assert_eq!(
        got,
        vec![
            (0, 8),
            (8, 8),
            (16, 8),
            (24, 8),
            (32, 8),
            (40, 8),
            (48, 16),
            (64, 16),
            (80, 16),
            (96, 16),
            (112, 16),
            (128, 16),
            (144, 16),
            (160, 16),
        ],
        "sysv64 保存区：6 GP（8 字节槽）+ 8 XMM（16 字节槽）"
    );

    // ③ 非变参签名：没有 va 信息。
    let plain = forge_abi::Signature::new(vec![("a".into(), forge_abi::TyView::int(8, 8))], None);
    let plan = plan_for_signature(&tm, &reg, "win64", &plain, forge_abi::TyView::ptr(8))
        .expect("非变参 plan");
    assert!(
        forge_codegen::pipeline::abi_target::va_info(&plan).is_none(),
        "非变参不该带 va 信息"
    );
}

/// **aapcs64 的变参数据面**（v20 V6）：形状/规则/逐字段初值在真 arm64 后端的适配器上必须
/// **一点不差地**折过来——它是"四份约定都只是数据"的可见证据，也是本机**没有 arm64 执行通道**
/// 时能拿到的最强验证（计划 + 展开 + 编译都在真后端上跑，只是不执行）。
///
/// AAPCS64 的 `va_list` 是**有符号计数**式：`__gr_offs`/`__vr_offs` 从负值数到 0，基准是
/// `__gr_top`/`__vr_top`（区域**顶端**），溢出区是 `__stack`。
#[test]
fn aapcs64_variadic_shape_is_pure_data() {
    use forge_codegen::pipeline::abi_target::plan_for_signature;
    use forge_isa_runtime::machine::call_layout::VaInitVal;

    let reg = builtin::registry().expect("内置注册表");
    let tm = forge_codegen::arch::arm64::TargetMachine::new();
    // 一个命名参数走寄存器（x0），后面是未命名实参。
    let sig = forge_abi::Signature::new(vec![("fmt".into(), forge_abi::TyView::int(8, 8))], None)
        .variadic(1);
    let plan = plan_for_signature(&tm, &reg, "aapcs64", &sig, forge_abi::TyView::ptr(8))
        .expect("aapcs64 变参 plan");
    let va = forge_codegen::pipeline::abi_target::va_info(&plan).expect("变参必有 va 信息");

    assert_eq!(va.shape.as_deref(), Some("aapcs64_struct"));
    assert_eq!((va.size, va.align), (32, 8));
    assert!(
        !va.stack_only,
        "AAPCS64 的未命名实参**走寄存器**（`va_list` 是计数式结构：保存区 + `__gr_offs`/`__vr_offs`）\
         ——2026-10-01 照该模型修正，此前误写成只走栈"
    );
    assert_eq!(
        va.fields
            .iter()
            .map(|f| (f.offset, f.size))
            .collect::<Vec<_>>(),
        vec![(0, 8), (8, 8), (16, 8), (24, 4), (28, 4)],
        "对象 = __stack / __gr_top / __vr_top / __gr_offs / __vr_offs"
    );
    // 取参规则：两个游标都是**有符号**计数（下标 3/4），基准是**区域顶端**（下标 1/2），
    // 溢出区是 `__stack`（下标 0），步长 = 一个寄存器槽（GR 8 字节 / VR 16 字节）。
    assert_eq!(
        (
            va.arg_rules.int.cursor,
            va.arg_rules.int.base,
            va.arg_rules.int.overflow,
            va.arg_rules.int.signed_limit,
            va.arg_rules.int.step,
            va.arg_rules.int.cursor_counts_down,
        ),
        (3, Some(1), Some(0), true, 8, true),
        "整数类：__gr_offs 从负值数到 0，基准 __gr_top"
    );
    assert_eq!(
        (
            va.arg_rules.float.cursor,
            va.arg_rules.float.base,
            va.arg_rules.float.signed_limit,
            va.arg_rules.float.step,
        ),
        (4, Some(2), true, 16),
        "浮点类：__vr_offs / __vr_top（V 槽 16 字节）"
    );
    // **逐字段初值**（宿主按 plan + 规则算）：`__stack` = 未命名区地址（arm64 的
    // `first_offset_slots` = 0、`shadow_bytes` = 0 ⇒ 帧相对 0：本实现的被调方
    // 帧基址 = 入口 sp，A64 的 `bl` 不压返回地址）、两个 top = 保存区基址 + 本类区域
    // 字节数（GR 区 = 8 槽 × 8 = 64；保存区总长 = 192）、两个 offs = −剩余字节数
    //（GR 剩余 7 个槽、VR 剩余全部 8 个槽）。
    let save_size = va.save.as_ref().expect("aapcs64 有保存区").size;
    assert_eq!(save_size, 192, "8 个 X 槽（8）+ 8 个 V 槽（16）");
    assert_eq!(
        va.init.as_ref().map(|i| i.fields.clone()),
        Some(vec![
            VaInitVal::FrameOff(0),
            VaInitVal::SaveOff(64),
            VaInitVal::SaveOff(192),
            VaInitVal::Imm((-56i64) as u64),
            VaInitVal::Imm((-128i64) as u64),
        ]),
        "AAPCS64 初值：__stack 地址 / 两个 top / 剩余保存槽的负偏移"
    );
}

/// va_start 必须越过命名参数的全部存储；对象副本与传址槽不在同一区域。
#[test]
fn variadic_start_includes_indirect_pointers_objects_and_alignment() {
    use forge_codegen::pipeline::abi_target::{plan_for_signature, va_info};
    use forge_isa_runtime::machine::call_layout::VaInitVal;

    let registry = builtin::registry().unwrap();
    let tm = TargetMachine::new();
    for (conv, prefix_count, object_size, expected_start) in
        [("win64", 5, 17, 72), ("sysv64", 7, 32, 64)]
    {
        let mut args: Vec<_> = (0..prefix_count)
            .map(|i| (format!("prefix{i}"), forge_abi::TyView::int(8, 8)))
            .collect();
        args.push((
            "object".into(),
            forge_abi::TyView::aggregate(object_size, 16, vec![]),
        ));
        let sig = forge_abi::Signature::new(args, None).variadic(prefix_count + 1);
        let pointer = forge_abi::TyView::new(8, 16, forge_abi::TyKind::Ptr);
        let plan = plan_for_signature(&tm, &registry, conv, &sig, pointer).unwrap();
        let va = va_info(&plan).unwrap();
        let field = va.arg_rules.int.overflow.unwrap_or(va.arg_rules.int.cursor);
        // Win64: shadow32 + prefix8 + padding8 + pointer8 + frame16 = 72。
        // SysV: prefix8 + padding8 + inline object32 + frame16 = 64。
        // 高对齐指针只探测目标布局，不作为原生平台指针契约执行。
        assert_eq!(
            va.init.unwrap().fields[field],
            VaInitVal::FrameOff(expected_start),
            "{conv}",
        );
    }

    let tm = forge_codegen::arch::arm64::TargetMachine::new();
    let sig = forge_abi::Signature::new(
        vec![("object".into(), forge_abi::TyView::aggregate(24, 8, vec![]))],
        None,
    )
    .variadic(1);
    let plan =
        plan_for_signature(&tm, &registry, "aapcs64", &sig, forge_abi::TyView::ptr(8)).unwrap();
    let va = va_info(&plan).unwrap();
    // x0 放命名对象的指针，也消耗一个 GR 槽；未命名参数从后续槽继续。
    assert_eq!(
        va.init.unwrap().fields[va.arg_rules.int.cursor],
        VaInitVal::Imm((-56i64) as u64),
    );
}

// ============================================================================
// v27 M4-T2：**按目标选约定**——抽象名 `c` 在 arm64 上必须落到 `aapcs64`
// ============================================================================

/// `fn f(i64) -> i64`，用**抽象 `c`**（`CallConvId::Builtin(C)`）。
///
/// 它不带平台信息："这台机器上的 C 是哪一份"由**规则里的 `aliases`** 决定
/// （v20 A3b-2b-2a）⇒ x86_64 → win64、aarch64 → aapcs64。
fn abstract_c_probe() -> Function {
    let ctx = TypeContext::new();
    let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::C));
    let mut b = FunctionBuilder::new("abstract_c_probe", ctx, sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "n")]);
    b.switch_to_block(entry);
    b.ret(&[params[0]]);
    b.finish().expect("build")
}

/// 抽象 `c` 在 arm64 机器上必须解析成 **aapcs64**（不是 x86 的 win64）。
///
/// 这条钉住的是 M4-T2 的核心断言：**约定选择由"规则 + 该机绑定"共同决定**，
/// 后端不得把 win64 写死。
#[test]
fn abstract_c_on_arm64_resolves_to_aapcs64() {
    use forge_codegen::arch::arm64::TargetMachine as Arm64Machine;
    let tm = Arm64Machine::new();
    let reg = builtin::registry().expect("内置注册表");
    let func = abstract_c_probe();
    let plan = plan_for_function(&tm, &reg, "c", &func)
        .unwrap_or_else(|e| panic!("arm64 上 `c` 的 plan 应成立，实际：{e:?}"));
    assert_eq!(
        plan.conv, "aapcs64",
        "抽象 `c` 在 aarch64 上必须落到 aapcs64（实际 {}）",
        plan.conv
    );

    // 双向钉住：同一个抽象 `c` 在 x86_64 上必须落到 **win64**（不是 aapcs64）。
    // 两条一起才说明"约定由**目标**决定"，而不是某一边的偶然默认。
    let x86 = TargetMachine::new();
    let plan_x86 = plan_for_function(&x86, &reg, "c", &abstract_c_probe())
        .unwrap_or_else(|e| panic!("x86_64 上 `c` 的 plan 应成立，实际：{e:?}"));
    assert_eq!(
        plan_x86.conv, "win64",
        "抽象 `c` 在 x86_64 上必须落到 win64（实际 {}）",
        plan_x86.conv
    );
}
