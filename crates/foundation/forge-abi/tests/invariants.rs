//! **不变量**：快照能抓"变了"，抓不到"错了"。这里逐条断言 plan 的语义约束，
//! 每一条都对应一个真实约定事实或一处曾经写错的地方。
//!
//! 全部断言只用 `AbiPlan` 的公开数据；不碰生成器、不跑机器码（那是 A3+ 的事）。

mod common;

use common::*;

#[test]
fn ilp32d_variadic_shape_has_pointer_width_and_double_object_width() {
    let reg = registry();
    let rules = reg.rules("ilp32d").unwrap();
    let shape = rules.hidden.va_list.as_ref().unwrap().resolve().unwrap();
    assert_eq!((shape.size, shape.align), (4, 4));
    assert_eq!((shape.fields[0].offset, shape.fields[0].size), (0, 4));
    let save = shape.save.as_ref().unwrap();
    assert_eq!(
        (save.int_slot, save.float_slot, save.contiguous),
        (4, 0, true)
    );
    assert_eq!(
        shape.float_arg.step,
        Some(8),
        "double 不能按指针大小截断推进"
    );
    let sig = Signature::new(
        vec![("v".into(), TyView::int(8, 8))],
        Some(TyView::int(8, 8)),
    );
    let plan = reg.plan(&riscv32(), "ilp32d", &sig).unwrap();
    assert_eq!(plan.stack.slot_bytes, 4);
}
use forge_abi::{
    AbiBinding, AbiError, AbiHooks, AbiPlan, AbiRegistry, AbiRules, AbiTarget, ArgLoc, ClassAction,
    ClassDir, DeclAttrs, Extension, Placement, PoolSlot, Purpose, RetLoc, Signature, SretInput,
    TyView,
};

fn registry() -> AbiRegistry {
    forge_abi::builtin::registry().expect("内置注册表")
}

fn plan(reg: &AbiRegistry, isa: &str, conv: &str, sig: &Signature) -> AbiPlan {
    let t = target_for(isa).expect("合成目标");
    reg.plan(&t, conv, sig)
        .unwrap_or_else(|e| panic!("{isa}/{conv} 规划失败：{e}"))
}

fn one(ty: TyView) -> Signature {
    Signature::new(vec![("a".into(), ty.clone())], Some(ty))
}

/// 取 plan 里第一个实参的落点。
fn arg0(plan: &AbiPlan) -> &Placement {
    &plan.args[0].place
}

// ───────────────── 位置计数：按位置 vs 按类 ─────────────────

/// Windows x64 的 int/float **共享位置游标**：第 2 个参数即使是浮点也进 XMM1。
#[test]
fn win64_counts_positions_not_classes() {
    let reg = registry();
    let sig = Signature::new(
        vec![("n".into(), i64_()), ("x".into(), f64_())],
        Some(i64_()),
    );
    let p = plan(&reg, "x86_64", "win64", &sig);
    assert_eq!(place_reg(&p.args[0].place), "RCX");
    assert_eq!(place_reg(&p.args[1].place), "XMM1");
}

/// SysV 与 RISC-V 按**类**各自计数：第 2 个参数是浮点 → XMM0 / F10。
#[test]
fn by_class_advances_two_independent_cursors() {
    let reg = registry();
    let sig = Signature::new(
        vec![("n".into(), i64_()), ("x".into(), f64_())],
        Some(i64_()),
    );
    let p = plan(&reg, "x86_64", "sysv64", &sig);
    assert_eq!(place_reg(&p.args[0].place), "RDI");
    assert_eq!(place_reg(&p.args[1].place), "XMM0");

    let p = plan(&reg, "riscv64", "lp64d", &sig);
    assert_eq!(place_reg(&p.args[0].place), "X10");
    assert_eq!(place_reg(&p.args[1].place), "F10");
}

#[test]
fn return_pools_can_count_independently_of_parameter_positions() {
    let sig = Signature::with_rets(
        vec![("n".into(), i64_()), ("x".into(), f64_())],
        vec![f64_(), i64_()],
    );
    let p = plan(&registry(), "x86_64", "rust", &sig);
    assert_eq!(place_reg(&p.args[0].place), "RCX");
    assert_eq!(place_reg(&p.args[1].place), "XMM1");
    assert_eq!(
        p.ret
            .reg_refs()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["XMM0", "RAX"]
    );
}

fn place_reg(p: &Placement) -> String {
    match p {
        Placement::Reg { reg, .. } => reg.name.clone(),
        Placement::RegPair { lo, hi } => format!("{}:{}", lo.name, hi.name),
        Placement::RegStack { regs, offset, .. } => format!(
            "{}:stack@{offset}",
            regs.iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(":")
        ),
        Placement::RegGroup { regs } => regs
            .iter()
            .map(|r| r.name.clone())
            .collect::<Vec<_>>()
            .join(":"),
        Placement::Stack { offset, .. } => format!("stack@{offset}"),
        Placement::StackByVal { offset, .. } => format!("stack_byval@{offset}"),
        Placement::Indirect { pointer, .. } => {
            format!(
                "indirect({})",
                pointer
                    .as_reg()
                    .map(|r| r.name.clone())
                    .unwrap_or("stack".into())
            )
        }
        Placement::Ignore => "ignore".into(),
    }
}

// ───────────────── HFA：只认浮点、槽数按类型 ─────────────────

/// `struct {i64,i64}` **不是** HFA：RISC-V 把它放 a0:a1（整数槽），不是 fa0:fa1。
///
/// 这条断言守住的是一个真实错值路径：早期把"同族同宽成员"不分整数/浮点都当 HFA，
/// 会让 16 字节整数结构体进浮点寄存器。
#[test]
fn integer_aggregate_is_not_hfa() {
    let reg = registry();
    let p = plan(&reg, "riscv64", "lp64d", &one(agg_ii()));
    assert_eq!(place_reg(arg0(&p)), "X10:X11");

    let p = plan(&reg, "riscv64", "lp64d", &one(hfa2()));
    assert_eq!(place_reg(arg0(&p)), "F10:F11");
}

/// 单成员 HFA 只占**一个**槽（写死 `slots = 2/4` 会白吃寄存器并把后面的参数挤到栈上）。
#[test]
fn single_member_hfa_takes_one_slot() {
    let reg = registry();
    let p = plan(&reg, "riscv64", "lp64d", &one(hfa1()));
    assert_eq!(place_reg(arg0(&p)), "F10");

    // 1 成员 HFA 之后再放一个 f64：应落在 F11（而不是被 1 成员 HFA 吃掉两个槽）。
    let sig = Signature::new(vec![("s".into(), hfa1()), ("x".into(), f64_())], None);
    let p = plan(&reg, "riscv64", "lp64d", &sig);
    assert_eq!(place_reg(&p.args[1].place), "F11");
}

/// 4 成员 HFA（AAPCS64）用 `RegGroup`：Q0-Q3 连续四槽。
#[test]
fn four_member_hfa_uses_register_group() {
    let mut reg = registry();
    // 真实 arm64 绑定缺浮点池；这里换成"补齐后"的合成绑定。
    reg.insert_binding_toml(AAPCS64_FULL_BINDING)
        .expect("合成绑定");
    let t = arm64_with_fpr();
    let param_only = |ty: TyView| Signature::new(vec![("s".into(), ty)], None);
    let p = reg
        .plan(&t, "aapcs64", &param_only(hfa4()))
        .expect("HFA4 参数");
    match &p.args[0].place {
        Placement::RegGroup { regs } => {
            let names: Vec<&str> = regs.iter().map(|r| r.name.as_str()).collect();
            assert_eq!(names, ["Q0", "Q1", "Q2", "Q3"]);
        }
        other => panic!("期望 RegGroup，实际 {other:?}"),
    }

    // 2 成员 HFA 仍是 RegPair（拆分的两个槽），1 成员是单寄存器。
    let p = reg.plan(&t, "aapcs64", &param_only(hfa2())).expect("HFA2");
    assert_eq!(place_reg(arg0(&p)), "Q0:Q1");
    let p = reg.plan(&t, "aapcs64", &param_only(hfa1())).expect("HFA1");
    assert_eq!(place_reg(arg0(&p)), "Q0");
}

/// 浮点寄存器不够时**整块走栈**（而不是"取一半"）。
#[test]
fn insufficient_hfa_registers_fall_back_to_stack_as_a_whole() {
    let mut reg = registry();
    reg.insert_binding_toml(AAPCS64_FULL_BINDING)
        .expect("合成绑定");
    let t = arm64_with_fpr();
    // 先用掉 Q0-Q4（5 个 f64），float 池只剩 Q5-Q7 = 3 个，装不下 4 成员 HFA。
    let mut params: Vec<(String, TyView)> = (0..5).map(|i| (format!("x{i}"), f64_())).collect();
    params.push(("s".into(), hfa4()));
    params.push(("tail".into(), f64_()));
    params.push(("integer".into(), i64_()));
    let sig = Signature::new(params, None).variadic(6);
    let p = reg.plan(&t, "aapcs64", &sig).expect("plan");
    assert_eq!(
        place_reg(&p.args[4].place),
        "Q4",
        "前 5 个 f64 应占满 Q0-Q4"
    );
    match &p.args[5].place {
        Placement::StackByVal { size, .. } => {
            assert_eq!(*size, 16)
        }
        other => panic!("期望整块走栈，实际 {other:?}"),
    }
    assert!(matches!(
        p.args[6].place,
        Placement::Stack { offset: 16, .. }
    ));
    assert_eq!(place_reg(&p.args[7].place), "X0", "耗尽 FP 不影响 GP");
    let start = &p.va_area.as_ref().unwrap().start;
    assert_eq!(
        (start.float_slots, start.int_slots, start.stack_bytes),
        (8, 0, 16)
    );
}

#[test]
fn padded_float_members_use_each_abis_own_classification() {
    let reg = registry();
    let padded = TyView::agg(
        16,
        vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 2],
    );
    let sig = one(padded);
    let a64 = plan(&reg, "arm64", "aapcs64", &sig);
    assert_eq!(place_reg(arg0(&a64)), "X0:X1");
    assert_eq!(ret_reg(&a64.ret), "X0:X1");
    let rv = plan(&reg, "riscv64", "lp64d", &sig);
    assert_eq!(place_reg(arg0(&rv)), "F10:F11");
    assert_eq!(ret_reg(&rv.ret), "F10:F11");
}

// ───────────────── 返回位：独立的返回寄存器 ─────────────────

/// 四份约定的 sret 落点**各不相同**——这正是旧实现"永远取首 int 参数槽"错的地方。
///
/// 顺带钉住一条**否定性**事实（v23 收尾 M7 实测）：**本仓不存在"非 sret 的栈返回"**——
/// 四份内置约定的 `ret_classify` 都把大聚合返回判成 `indirect = { via = "hidden_sret" }`
/// （win64 阈值 `>8B`、其余三份 `>16B`），`RetLoc` 也**没有**栈变体（只有
/// `Reg`/`RegPair`/`RegGroup`/`Indirect`/`Void`）；即便某份约定给返回位写
/// `do = { stack = {} }`，引擎那条臂也会把它**走 sret 指针**（"栈上返回需要约定声明
/// `hidden.sret`"）。所以"`>16B` 非 sret 栈返回"这个待办**没有消费者**——
/// 发射侧的 `ArgPlace::StackByVal` 说的是**实参**（sysv64 `>16B` 实参按值进传出区，已接）。
#[test]
fn wide_return_uses_each_conventions_own_sret_slot() {
    let reg = registry();
    let cases = [
        ("x86_64", "win64", "RCX"),
        ("x86_64", "sysv64", "RDI"),
        ("arm64", "aapcs64", "X8"),
        ("riscv64", "lp64d", "X10"),
    ];
    for (isa, conv, want) in cases {
        let p = plan(&reg, isa, conv, &one(agg24()));
        assert!(
            matches!(p.ret, RetLoc::Indirect { .. }),
            "{conv}: 大聚合返回必须是 sret（没有栈返回这条路）：{p:?}"
        );
        let sret = p
            .hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .unwrap_or_else(|| panic!("{conv} 没给 sret"));
        assert_eq!(sret.name, want, "{conv} 的 sret 落点");
        // sret 指针**不占**用户参数：第一个用户参数不能与它同号。
        let a0 = place_reg(arg0(&p));
        assert_ne!(a0, want, "{conv}: 第一个实参与 sret 指针撞号（{a0}）");
    }
}

/// 标量返回走**返回池**，不是参数池：Win64 在 RAX（参数却从 RCX 起）。
#[test]
fn scalar_return_uses_return_pool() {
    let reg = registry();
    let p = plan(&reg, "x86_64", "win64", &one(i64_()));
    assert_eq!(ret_reg(&p.ret), "RAX");
    let p = plan(&reg, "x86_64", "sysv64", &one(i64_()));
    assert_eq!(ret_reg(&p.ret), "RAX");
    // 浮点返回：XMM0 / F10（aapcs64 缺浮点池 → 见 errors.rs 的 GAP 断言）。
    let p = plan(&reg, "x86_64", "win64", &one(f64_()));
    assert_eq!(ret_reg(&p.ret), "XMM0");
    let p = plan(&reg, "riscv64", "lp64d", &one(f64_()));
    assert_eq!(ret_reg(&p.ret), "F10");
}

fn ret_reg(r: &RetLoc) -> String {
    match r {
        RetLoc::Reg { reg } => reg.name.clone(),
        RetLoc::RegPair { lo, hi } => format!("{}:{}", lo.name, hi.name),
        other => format!("{other:?}"),
    }
}

/// ≤16B 聚合的**双槽返回**：SysV 用 RAX:RDX（返回池的两槽，与参数池无关）。
#[test]
fn two_slot_return_uses_return_pool_pair() {
    let reg = registry();
    let p = plan(&reg, "x86_64", "sysv64", &one(agg_ii()));
    assert_eq!(ret_reg(&p.ret), "RAX:RDX");
    let p = plan(&reg, "riscv64", "lp64d", &one(agg_ii()));
    assert_eq!(ret_reg(&p.ret), "X10:X11");
}

// ───────────────── 全局不变量 ─────────────────

/// 所有 (ISA, 约定) × 语料：寄存器不重复记账、clobber 与被保存集不交、栈参数不重叠。
#[test]
fn plan_invariants_hold_for_every_case() {
    let reg = registry();
    let cases: Vec<Case> = corpus().into_iter().chain(variadic_cases()).collect();
    let combos = [
        ("x86_64", "win64"),
        ("x86_64", "sysv64"),
        ("arm64", "aapcs64"),
        ("riscv64", "lp64d"),
    ];
    let mut checked = 0usize;
    for (isa, conv) in combos {
        let t = target_for(isa).unwrap();
        for case in &cases {
            let Ok(p) = reg.plan(&t, conv, &case.sig) else {
                continue; // 规划不了的组合由 errors.rs 的 GAP 断言覆盖
            };
            checked += 1;
            let (mut regs, mut ends) = (Vec::new(), Vec::new());
            let mut wants_byval = false;
            for a in &p.args {
                collect_regs(&a.place, &mut regs);
                if let Placement::Stack { offset, size, .. } = &a.place {
                    assert!(
                        (*offset as u32) >= p.stack.first_arg_offset as u32,
                        "{isa}/{conv}/{}: 栈偏移 {offset} 低于首参偏移 {}",
                        case.name,
                        p.stack.first_arg_offset
                    );
                    ends.push(*offset as u32 + *size);
                }
                if let Placement::Indirect {
                    copy_offset: Some(at),
                    ..
                } = &a.place
                {
                    wants_byval = true;
                    assert!(
                        *at < p.stack.byval_area_bytes,
                        "{isa}/{conv}/{}: byval 副本偏移 {at} 不在临时区（{} 字节）内",
                        case.name,
                        p.stack.byval_area_bytes
                    );
                }
            }
            // 副本区与传出参数区**分开记账**：有 byval 副本就得有临时区，反之亦然。
            assert_eq!(
                wants_byval,
                p.stack.byval_area_bytes > 0,
                "{isa}/{conv}/{}: byval 临时区记账不一致（{} 字节）",
                case.name,
                p.stack.byval_area_bytes
            );
            for h in p
                .hidden
                .sret
                .iter()
                .filter_map(forge_abi::PointerLoc::as_reg)
                .chain(p.hidden.context.iter())
                .chain(p.hidden.variadic.iter().map(|meta| &meta.reg))
            {
                regs.push(h.index);
            }
            let mut uniq = regs.clone();
            uniq.sort_unstable();
            uniq.dedup();
            assert_eq!(
                uniq.len(),
                regs.len(),
                "{isa}/{conv}/{}: 同一寄存器被记了两次（{regs:?}）",
                case.name
            );

            // 返回寄存器**单独**校验：它可以与参数同号（AAPCS64 的 x0 既是首个参数也是
            // 返回寄存器、RISC-V 的 a0 同理），但必须是本 ISA 的真实寄存器。
            let mut rets = Vec::new();
            collect_ret_regs(&p.ret, &mut rets);
            for i in rets {
                assert!(
                    i < t.reg_count(),
                    "{isa}/{conv}/{}: 返回寄存器号 {i} 超出寄存器总数",
                    case.name
                );
            }

            // 被保存集 ∩ clobber = ∅，且 clobber 都是可分配的物理寄存器。
            for c in &p.clobbers {
                assert!(
                    !p.callee_saved
                        .regs
                        .iter()
                        .any(|r| t.register_topology().affects(c.physical(), r.preg())),
                    "{isa}/{conv}/{}: {:?} 既被保存又被列为 clobber",
                    case.name,
                    c
                );
                assert!(
                    t.allocatable_views().contains(&c.reg),
                    "{isa}/{conv}/{}: clobber {:?} 不可分配",
                    case.name,
                    c
                );
            }

            // 栈参数区要能装下最后一个字节。落点偏移是**被调方视角**（已含 shadow），
            // 而 `arg_area_bytes = 参数区 + shadow` —— 所以两边的差就是 `first_arg_offset`。
            if let Some(max_end) = ends.iter().max() {
                let need = max_end - p.stack.first_arg_offset as u32;
                assert!(
                    p.stack.arg_area_bytes >= need,
                    "{isa}/{conv}/{}: arg_area {} < 需要 {need}",
                    case.name,
                    p.stack.arg_area_bytes
                );
            }
        }
    }
    assert!(checked > 60, "语料覆盖太少（只算了 {checked} 条）");
}

fn collect_regs(p: &Placement, out: &mut Vec<u32>) {
    match p {
        Placement::Reg { reg, .. } => out.push(reg.index),
        Placement::RegPair { lo, hi } => {
            out.push(lo.index);
            out.push(hi.index);
        }
        Placement::RegGroup { regs } | Placement::RegStack { regs, .. } => {
            out.extend(regs.iter().map(|r| r.index))
        }
        Placement::Indirect { pointer, .. } => {
            if let Some(p) = pointer.as_reg() {
                out.push(p.index);
            }
        }
        Placement::Stack { .. } | Placement::StackByVal { .. } | Placement::Ignore => {}
    }
}

fn collect_ret_regs(r: &RetLoc, out: &mut Vec<u32>) {
    match r {
        RetLoc::Reg { reg } => out.push(reg.index),
        RetLoc::RegPair { lo, hi } => {
            out.push(lo.index);
            out.push(hi.index);
        }
        RetLoc::RegGroup { regs } => out.extend(regs.iter().map(|r| r.index)),
        RetLoc::Indirect { .. } | RetLoc::Void => {}
    }
}

/// 变参：`variadic_stack_only` 的约定把**未命名实参**全赶到栈上；SysV 继续用寄存器。
#[test]
fn variadic_unnamed_arguments_follow_the_convention() {
    let reg = registry();
    // 命名 1 个（i64）+ 未命名 3 个（i64）。
    let sig = Signature::new(
        vec![
            ("a".into(), i64_()),
            ("b".into(), i64_()),
            ("c".into(), i64_()),
            ("d".into(), i64_()),
        ],
        Some(i64_()),
    )
    .variadic(1);

    let p = plan(&reg, "x86_64", "win64", &sig);
    assert!(
        matches!(p.args[0].place, Placement::Reg { .. }),
        "命名参数应在寄存器"
    );
    for a in &p.args[1..] {
        assert!(
            matches!(a.place, Placement::Reg { .. }),
            "win64 的未命名实参应进寄存器：{a:?}"
        );
    }
    assert!(p.va_area.is_some(), "变参应有 va_area");

    let p = plan(&reg, "x86_64", "sysv64", &sig);
    assert!(
        matches!(p.args[1].place, Placement::Reg { .. }),
        "SysV 的未命名实参继续用寄存器"
    );
    assert_eq!(
        p.hidden.variadic.first().map(|m| m.reg.name.as_str()),
        Some("AL"),
        "SysV 变参要报 `%al`"
    );
}

/// **未命名实参专属分类**（v20 Q7 `variadic_classify`）：psABI 可以说"变参按**另一套**约定传"
/// ——RISC-V 的 `riscv-cc.adoc` 在浮点调用约定一节写着 *"The remainder of this section applies
/// only to named arguments. **Variadic arguments are passed according to the integer
/// calling convention.**"* ⇒ LP64D 上变参的浮点也走整数寄存器。
///
/// 这条钉住"两条轴都在、且只影响未命名那些"：① 有 `variadic_classify` 时命名实参仍走
/// `classify`（浮点进浮点池）、未命名实参走整数池；② 去掉那张表 ⇒ 未命名实参回到普通分类
/// （证明变化来自**数据**，不是引擎里的某个 ISA 分支）。
#[test]
fn variadic_classify_switches_only_the_unnamed_arguments() {
    let rules_with = r#"
name = "vswitch"
classify = [
  { when = { kind = "float", size_le = 8 }, do = { direct = { pool = "float" } } },
  { when = { kind = "scalar" },             do = { direct = { pool = "int" } } },
]
# 未命名实参按整数约定（浮点也进整数池）——与 RISC-V psABI 同款。
variadic_classify = [ { when = { kind = "scalar" }, do = { direct = { pool = "int" } } } ]
# 变参签名要求声明 `va_list` 形状（本用例只关心分类，用最简预置）。
hidden = { va_list = "win64_stack" }
"#;
    let rules_without = rules_with
        .lines()
        .filter(|l| !l.trim_start().starts_with("variadic_classify"))
        .collect::<Vec<_>>()
        .join("\n");
    let binding = r#"
isa = "x86_64"
conv = "vswitch"
[pools]
int = ["RDI", "RSI", "RDX"]
float = ["XMM0", "XMM1"]
ret_int = ["RAX"]
"#;
    // 命名 1 个 f64 + 未命名 1 个 f64。
    let sig = Signature::new(
        vec![("p".into(), f64_()), ("v".into(), f64_())],
        Some(i64_()),
    )
    .variadic(1);

    let mut reg = AbiRegistry::new();
    reg.insert_rules_toml(rules_with).expect("注册规则");
    reg.insert_binding_toml(binding).expect("注册绑定");
    let t = target_for("x86_64").expect("合成目标");
    let p = reg.plan(&t, "vswitch", &sig).expect("plan");
    assert_eq!(
        place_reg(&p.args[0].place),
        "XMM0",
        "命名实参仍走 classify（浮点池）"
    );
    assert_eq!(
        place_reg(&p.args[1].place),
        "RDI",
        "未命名实参走 variadic_classify（整数池）"
    );

    // 去掉 `variadic_classify` ⇒ 未命名实参回到普通分类（浮点池）。
    let mut reg = AbiRegistry::new();
    reg.insert_rules_toml(&rules_without).expect("注册规则");
    reg.insert_binding_toml(binding).expect("注册绑定");
    let p = reg.plan(&t, "vswitch", &sig).expect("plan");
    assert_eq!(
        place_reg(&p.args[1].place),
        "XMM1",
        "没有专属分类时，未命名实参与命名实参同一套"
    );
}

/// **保存区可以只收一个类**（v20 Q7，`save.float_slot = 0`）：RISC-V 定本说保存区装的是
/// "**integer argument registers** not used for named arguments"——变参实参一律按整数约定传，
/// 所以浮点池**不占槽**。这一条很要紧：线性游标要靠"整数寄存器之后紧接栈实参"才成立。
#[test]
fn zero_slot_width_keeps_a_class_out_of_the_save_area() {
    let rules = |float_slot: u32| {
        format!(
            r#"
name = "intsave"
classify = [ {{ when = {{ kind = "scalar" }}, do = {{ direct = {{ pool = "int" }} }} }} ]
hidden = {{ va_list = {{ size = 8, align = 8,
  fields = [ {{ name = "area", offset = 0, size = 8 }} ],
  save = {{ int_slot = 8, float_slot = {float_slot} }},
  int_arg = {{ cursor = "area" }},
  float_arg = {{ cursor = "area", step = 8 }} }} }}
"#
        )
    };
    let binding = r#"
isa = "x86_64"
conv = "intsave"
[pools]
int = ["RDI", "RSI"]
float = ["XMM0", "XMM1"]
ret_int = ["RAX"]
"#;
    let sig = Signature::new(
        vec![("a".into(), i64_()), ("b".into(), i64_())],
        Some(i64_()),
    )
    .variadic(1);
    let t = target_for("x86_64").expect("合成目标");

    let mut reg = AbiRegistry::new();
    reg.insert_rules_toml(&rules(0)).expect("注册规则");
    reg.insert_binding_toml(binding).expect("注册绑定");
    let p = reg.plan(&t, "intsave", &sig).expect("plan");
    let save = p
        .va_area
        .as_ref()
        .and_then(|v| v.save.as_ref())
        .expect("声明了保存区");
    assert_eq!(save.slots.len(), 2, "只有整数池的两个寄存器");
    assert!(
        save.slots.iter().all(|s| !s.reg.name.starts_with("XMM")),
        "浮点槽不该出现在保存区里：{:?}",
        save.slots
    );
    assert_eq!(save.size, 16, "保存区 = 2 个整数槽 × 8");
    assert_eq!(
        p.va_area.as_ref().unwrap().arg_rules.float.step,
        8,
        "浮点取参规则显式给了 step = 8（与整数游标同一条）"
    );

    // 对照：槽宽非 0 ⇒ 两类都进保存区（旧行为不变）。
    let mut reg = AbiRegistry::new();
    reg.insert_rules_toml(&rules(16)).expect("注册规则");
    reg.insert_binding_toml(binding).expect("注册绑定");
    let p = reg.plan(&t, "intsave", &sig).expect("plan");
    let save = p
        .va_area
        .as_ref()
        .and_then(|v| v.save.as_ref())
        .expect("声明了保存区");
    assert_eq!(save.slots.len(), 4, "两类都进保存区（2 整数 + 2 浮点）");
    assert_eq!(save.size, 2 * 8 + 2 * 16);
}

/// 约定声明保存池与固定资源义务，具体保存方式由目标帧实现决定。
#[test]
fn callee_save_obligations_come_from_the_convention() {
    let reg = registry();
    let p = plan(&reg, "x86_64", "win64", &one(i64_()));
    assert!(p.callee_saved.includes_fp, "x86 的 prologue 保存帧指针");
    let names: Vec<&str> = p
        .callee_saved
        .regs
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert!(names.contains(&"RBX") && names.contains(&"RDI"));
    assert!(!names.contains(&"RBP"), "RBP 由帧件负责，不进池");

    let p = plan(&reg, "riscv64", "lp64d", &one(i64_()));
    assert!(p.callee_saved.includes_link, "riscv 的 ra 也要保存");
}

// ───────────────── 宿主钩子与"数据表达不了的部分" ─────────────────

/// 一份**自定义**约定：PoC 语言约定（context 寄存器 + 变参长度寄存器 + 被叫方弹栈 +
/// 整数对拆分），用来证明这些格子真的被引擎执行（内置约定都没启用它们）。
const POC_RULES: &str = r#"
name = "poc"
position = "by_class"
int_pool = "int"
float_pool = "float"
stack_align = 16
stack = { slot_bytes = 8, first_offset_slots = 1 }
classify = [
  { when = { kind = "float", size_le = 8 }, do = { direct = { pool = "float" } } },
  { when = { kind = "aggregate", size_le = 16 }, do = { pair = { lo = "int", hi = "int" } } },
  { when = { kind = "scalar", size_le = 8 }, do = { direct = { pool = "int" } } },
]
ret_classify = [
  { when = { kind = "scalar", size_le = 8 }, do = { direct = { pool = "ret_int" } } },
]
hidden = { sret = [{ input={kind='fixed',pool= "sret" } }], context_pool = "ctx", context_slot = 0, variadic = [{ pool = "va_len", carrier = { integer = { bits = 32 } }, value = { kind = "argument_count", unnamed = true } }], va_list = "sysv_reg_save" }
callee_saved = { pools = ["cs_gpr"], includes_fp = true }
callee_pop = "sum_stack_args"
variadic_stack_only = true
"#;

const POC_BINDING: &str = r#"
isa = "poc_isa"
conv = "poc"
[pools]
int = ["R1", "R2", "R3"]
float = ["F1", "F2"]
cs_gpr = ["R10"]
ret_int = ["R0"]
sret = ["R8"]
ctx = ["R7"]
va_len = ["R9"]
"#;

/// 最小 `AbiTarget`（PoC 用）：R0-R10，名字即号。
struct PocTarget;

fn poc_target() -> PocTarget {
    PocTarget
}

impl forge_abi::AbiTarget for PocTarget {
    fn register_topology(&self) -> forge_ir::RegTopology {
        forge_ir::RegTopology::new((0..11).map(|i| {
            let region = forge_ir::RegRegion::new(i, 0, 64);
            (
                forge_ir::PReg::new(i, forge_ir::RegClass::GPR(64)),
                forge_ir::RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> forge_abi::TyView {
        forge_abi::TyView::ptr(8)
    }
    fn isa_name(&self) -> &str {
        "poc_isa"
    }
    fn reg_count(&self) -> u32 {
        11
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        Some(format!("R{index}"))
    }
    /// 测试替身：单一整数类（8 字节），类内号 = 物理号。
    fn reg_class(&self, _index: u32) -> forge_ir::RegClass {
        forge_ir::RegClass::GPR(64)
    }
    fn reg_slot(&self, index: u32) -> u32 {
        index
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('R')?.parse().ok()
    }
    fn pinned(&self, _index: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..11).collect()
    }
}

/// 自省钩子：既按方向改分类，又在 plan 出锅后改 clobber。
struct Hook {
    dirs: std::sync::Mutex<Vec<ClassDir>>,
}

impl AbiHooks for Hook {
    fn classify(
        &self,
        _rules: &AbiRules,
        ty: &TyView,
        dir: ClassDir,
        _attrs: &DeclAttrs,
    ) -> Option<ClassAction> {
        self.dirs.lock().unwrap().push(dir);
        // 语言规则：16 字节聚合**当参数**按值拆两槽，**当返回**走 sret。
        if ty.is_aggregate() && dir == ClassDir::Ret {
            return Some(ClassAction::Indirect {
                via: forge_abi::IndirectVia::HiddenSret,
            });
        }
        None
    }

    fn adjust_plan(&self, plan: &mut AbiPlan) {
        plan.note = Some("hooked".into());
    }
}

#[test]
fn hooks_can_override_classification_and_adjust_the_plan() {
    let mut reg = AbiRegistry::with_builtin_rules().expect("内置规则");
    reg.insert_rules_toml(POC_RULES).expect("PoC 规则");
    reg.insert_binding_toml(POC_BINDING).expect("PoC 绑定");
    reg.insert_hooks(
        "poc",
        std::sync::Arc::new(Hook {
            dirs: std::sync::Mutex::new(Vec::new()),
        }),
    );
    let t = poc_target();

    // 变参 + context + 返回值：hidden 槽全部落位；未命名实参走栈；被叫方弹栈按栈参字节数。
    let sig = Signature::new(
        vec![("a".into(), i64_()), ("b".into(), f64_())],
        Some(agg_ii()),
    )
    .variadic(1);
    let p = reg.plan(&t, "poc", &sig).expect("plan");
    assert_eq!(
        p.hidden.context.as_ref().map(|r| r.name.as_str()),
        Some("R7")
    );
    assert_eq!(
        p.hidden.variadic.first().map(|m| m.reg.name.as_str()),
        Some("R9")
    );
    assert_eq!(p.note.as_deref(), Some("hooked"));
    // 返回值被钩子改成 sret（独立池 → R8），指针不占用户参数槽。
    assert!(matches!(p.ret, RetLoc::Indirect { .. }));
    assert_eq!(
        p.hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .map(|r| r.name.as_str()),
        Some("R8")
    );
    assert_eq!(place_reg(arg0(&p)), "R1");
    assert!(p.callee_pop_bytes > 0, "SumStackArgs 应算出实际栈参字节数");
}

/// 未注册的约定 / 未注册的绑定 —— fail-closed，且错误消息要指路。
#[test]
fn unregistered_convention_and_binding_fail_closed() {
    let reg = AbiRegistry::with_builtin_rules().expect("内置规则");
    let t = target_for("arm64").unwrap();
    let err = reg.plan(&t, "aapcs64", &one(i64_())).unwrap_err();
    assert!(matches!(err, AbiError::BadRules { .. }), "{err:?}");
    assert!(err.to_string().contains("绑定"), "消息要指出缺绑定：{err}");

    let err = reg.plan(&t, "nosuchconv", &one(i64_())).unwrap_err();
    assert!(err.to_string().contains("未注册"), "{err}");
}

/// 自定义约定的最小可用形态：参数/返回/hidden 都按数据走。
#[test]
fn custom_convention_is_usable_from_data_only() {
    let mut reg = AbiRegistry::new();
    reg.insert_rules_toml(POC_RULES).expect("PoC 规则");
    reg.insert_binding_toml(POC_BINDING).expect("PoC 绑定");
    let t = poc_target();
    let sig = Signature::new(
        vec![
            ("a".into(), i64_()),
            ("b".into(), i64_()),
            ("c".into(), i64_()),
        ],
        Some(i64_()),
    );
    let p = reg.plan(&t, "poc", &sig).expect("plan");
    assert_eq!(place_reg(arg0(&p)), "R1");
    assert_eq!(ret_reg(&p.ret), "R0");
    // `pair { lo = "int", hi = "int" }` 路径。
    let sig = Signature::new(vec![("s".into(), agg_ii())], None);
    let p = reg.plan(&t, "poc", &sig).expect("plan");
    assert_eq!(place_reg(arg0(&p)), "R1:R2");
    // 池耗尽 → 走栈（不是报错）。
    let sig = Signature::new(
        vec![
            ("a".into(), i64_()),
            ("b".into(), i64_()),
            ("c".into(), i64_()),
            ("d".into(), i64_()),
        ],
        None,
    );
    let p = reg.plan(&t, "poc", &sig).expect("plan");
    assert!(matches!(p.args[3].place, Placement::Stack { .. }));
}

/// **声明属性真的改变规划**（v20 A2b）——不是装饰：
///
/// - `byval` → 按完整对象分类，间接副本大小来自对象，寄存器对象保留载体；
/// - `sret` → 该形参占约定声明的 **hidden sret 槽**（不再按普通参数分类），并记进 `hidden.sret`；
/// - `zeroext`/`signext` → 落点带 `Extension`；
/// - `inreg` → 分类说走栈时再试一次寄存器；
/// - `align(N)` → 栈落点对齐抬到 N。
#[test]
fn declared_attributes_change_the_plan() {
    let reg = registry();

    // ① 对象类型决定大小和间接传递；byval 标记不能把 i64 另改成 24 字节。
    let plain = plan(&reg, "x86_64", "win64", &one(i64_()));
    assert_eq!(place_reg(arg0(&plain)), "RCX");
    let byval_sig = Signature::new(vec![("p".into(), TyView::aggregate(24, 8, vec![]))], None)
        .with_attrs(vec![DeclAttrs {
            byval: true,
            ..DeclAttrs::default()
        }]);
    let p = plan(&reg, "x86_64", "win64", &byval_sig);
    match arg0(&p) {
        Placement::Indirect {
            pointer,
            copy_offset: Some(0),
        } => assert_eq!(pointer.as_reg().map(|r| r.name.as_str()), Some("RCX")),
        other => panic!("byval 应变成栈上副本 + 指针，实际 {other:?}"),
    }
    assert_eq!(p.stack.byval_area_bytes, 24, "副本区按完整对象大小计算");

    // ② sret：形参占 hidden sret 槽（win64 = RCX；AAPCS64 = **x8**，本片 arm64 无浮点池不影响）。
    let sret_sig = Signature::new(vec![("out".into(), ptr_())], None).with_attrs(vec![DeclAttrs {
        sret: true,
        ..DeclAttrs::default()
    }]);
    for (isa, conv, want) in [
        ("x86_64", "win64", "RCX"),
        ("riscv64", "lp64d", "X10"),
        ("arm64", "aapcs64", "X8"),
    ] {
        let p = plan(&reg, isa, conv, &sret_sig);
        assert_eq!(
            p.hidden
                .sret
                .as_ref()
                .and_then(forge_abi::PointerLoc::as_reg)
                .map(|r| r.name.as_str()),
            Some(want),
            "{conv} 的 sret 槽"
        );
        // 参数值是缓冲指针本身，不读取缓冲内容；用途保留隐藏返回语义。
        match arg0(&p) {
            Placement::Reg {
                reg,
                purpose: forge_abi::Purpose::StructReturn,
                ..
            } => assert_eq!(reg.name, want, "{conv}：sret 指针所在寄存器"),
            other => panic!("{conv}：`sret` 形参应直接传递缓冲指针，实际 {other:?}"),
        }
        // 用户实参不能与 sret 指针撞号：下一参数从别的槽开始。
        let two = Signature::new(vec![("out".into(), ptr_()), ("x".into(), i64_())], None)
            .with_attrs(vec![
                DeclAttrs {
                    sret: true,
                    ..DeclAttrs::default()
                },
                DeclAttrs::default(),
            ]);
        let p = plan(&reg, isa, conv, &two);
        assert_ne!(
            place_reg(&p.args[1].place),
            want,
            "{conv}：第二个参数不能撞 sret 槽"
        );
    }

    // ③ 扩展属性折进落点。
    for (attrs, want) in [
        (
            DeclAttrs {
                zeroext: true,
                ..DeclAttrs::default()
            },
            Extension::ZeroExt,
        ),
        (
            DeclAttrs {
                signext: true,
                ..DeclAttrs::default()
            },
            Extension::SignExt,
        ),
    ] {
        let sig = Signature::new(vec![("v".into(), i32_())], None).with_attrs(vec![attrs]);
        let p = plan(&reg, "x86_64", "win64", &sig);
        match arg0(&p) {
            Placement::Reg { ext, .. } => assert_eq!(*ext, want),
            other => panic!("{other:?}"),
        }
    }
    // signext 优先（两个都写时按 LLVM 语义取 signext）。
    let both = DeclAttrs {
        zeroext: true,
        signext: true,
        ..DeclAttrs::default()
    };
    assert_eq!(both.extension(), Extension::SignExt);

    // ④ align(32)：栈落点对齐抬到 32。
    let sig = Signature::new(vec![("s".into(), i64_())], None).with_attrs(vec![DeclAttrs {
        align: Some(32),
        ..DeclAttrs::default()
    }]);
    // riscv 的 int 池只有 8 个槽，9 个参数就把第 9 个挤到栈上。
    let mut params: Vec<(String, TyView)> = (0..8).map(|i| (format!("a{i}"), i64_())).collect();
    params.push(("s".into(), i64_()));
    let mut attrs = vec![DeclAttrs::default(); 8];
    attrs.push(DeclAttrs {
        align: Some(32),
        ..DeclAttrs::default()
    });
    let sig9 = Signature::new(params, None).with_attrs(attrs);
    let p = plan(&reg, "riscv64", "lp64d", &sig9);
    match &p.args[8].place {
        Placement::Stack { align, .. } => assert_eq!(*align, 32, "声明的对齐要生效"),
        other => panic!("{other:?}"),
    }
    let _ = sig;
}

/// 隐藏结果地址从聚合返回转成显式 sret 指针后，用户参数的物理位置必须不变。
/// 浮点首参验证 Win64 共享槽预留；AArch64 的独立 x8 池不得推迟 d0/x0。
#[test]
fn materialized_sret_preserves_user_argument_locations() {
    let reg = registry();
    for (isa, conv) in [
        ("x86_64", "win64"),
        ("x86_64", "sysv64"),
        ("arm64", "aapcs64"),
        ("riscv64", "lp64d"),
    ] {
        let params = vec![("fp".into(), f64_()), ("n".into(), i64_())];
        let implicit = plan(
            &reg,
            isa,
            conv,
            &Signature::new(params.clone(), Some(TyView::agg(8, vec![i64_(); 3]))),
        );
        let mut explicit_params = vec![("out".into(), ptr_())];
        explicit_params.extend(params);
        let explicit = plan(
            &reg,
            isa,
            conv,
            &Signature::new(explicit_params, None).with_attrs(vec![DeclAttrs {
                sret: true,
                ..Default::default()
            }]),
        );
        assert_eq!(implicit.hidden.sret, explicit.hidden.sret, "{conv}");
        for (original, materialized) in implicit.args.iter().zip(&explicit.args[1..]) {
            assert_eq!(
                original.place, materialized.place,
                "{conv}: {}",
                original.what
            );
        }
        if conv == "win64" {
            assert_eq!(implicit.args[0].place.as_reg().unwrap().name, "XMM1");
        }
    }
}

/// “入口在哪”与“是否回送”是两件事：RISC-V 的 a0 兼作普通返回槽也不构成回送保证。
#[test]
fn sret_echo_is_an_independent_physical_output() {
    let registry = registry();
    for (isa, conv, echo) in [
        ("x86_64", "win64", Some("RAX")),
        ("x86_64", "sysv64", Some("RAX")),
        ("arm64", "aapcs64", None),
        ("riscv64", "lp64d", None),
    ] {
        let implicit = Signature::new(vec![], Some(TyView::agg(8, vec![i64_(); 3])));
        let explicit =
            Signature::new(vec![("out".into(), ptr_())], None).with_attrs(vec![DeclAttrs {
                sret: true,
                ..Default::default()
            }]);
        for sig in [implicit, explicit] {
            let p = plan(&registry, isa, conv, &sig);
            assert_eq!(
                p.hidden.sret_echo.as_ref().map(|r| r.name.as_str()),
                echo,
                "{conv}"
            );
        }
        assert!(
            plan(&registry, isa, conv, &one(i64_()))
                .hidden
                .sret_echo
                .is_none()
        );
    }
}

/// 晚出现的 sret 按声明选择源位置分配或提前预留，不能一律占用首个整数槽。
#[test]
fn late_sret_parameter_follows_the_declared_reservation_policy() {
    let sig =
        Signature::new(vec![("n".into(), i64_()), ("out".into(), ptr_())], None).with_attrs(vec![
            DeclAttrs::default(),
            DeclAttrs {
                sret: true,
                ..Default::default()
            },
        ]);
    let mut reg = registry();
    let rules = reg.rules("win64").unwrap().clone();
    let binding = reg.binding("x86_64", "win64").unwrap().clone();
    assert!(matches!(
        rules.hidden.sret[0].input,
        SretInput::SourceParameter { .. }
    ));
    for (conv, input, ordinary, result_pointer) in [
        (
            "late_sret_source",
            rules.hidden.sret[0].input.clone(),
            "RCX",
            "RDX",
        ),
        (
            "late_sret_fixed",
            SretInput::Fixed(PoolSlot {
                pool: rules.int_pool.clone(),
                slot: 0,
            }),
            "RDX",
            "RCX",
        ),
    ] {
        let mut declared = rules.clone();
        declared.name = conv.into();
        declared.hidden.sret[0].input = input;
        let mut selected = binding.clone();
        selected.conv = conv.into();
        reg.insert_rules(declared).unwrap();
        reg.insert_binding(selected).unwrap();
        let p = plan(&reg, "x86_64", conv, &sig);
        assert_eq!(p.args[0].place.as_reg().unwrap().name, ordinary, "{conv}");
        assert_eq!(
            p.args[1].place.as_reg().unwrap().name,
            result_pointer,
            "{conv}"
        );
        assert_eq!(
            p.hidden.sret.as_ref().unwrap().as_reg().unwrap().name,
            result_pointer,
            "{conv}"
        );
    }
}

/// inreg 必须由约定明确分类；内置 Win64 未声明时不能隐式重试整数池。
#[test]
fn inreg_requires_explicit_convention_classification() {
    let reg = registry();
    let mut params: Vec<(String, TyView)> = (0..4).map(|i| (format!("a{i}"), i64_())).collect();
    params.push(("x".into(), i64_()));
    let plain = plan(
        &reg,
        "x86_64",
        "win64",
        &Signature::new(params.clone(), None),
    );
    assert!(
        matches!(plain.args[4].place, Placement::Stack { .. }),
        "win64 第 5 个 int 参数走栈"
    );
    let mut attrs = vec![DeclAttrs::default(); 4];
    attrs.push(DeclAttrs {
        inreg: true,
        ..DeclAttrs::default()
    });
    let error = reg
        .plan(
            &x86_64(),
            "win64",
            &Signature::new(params, None).with_attrs(attrs),
        )
        .unwrap_err();
    assert!(error.to_string().contains("inreg"));
}

/// `AbiBinding` 的具名选择子与索引选择子等价（同一台机器两种写法）。
#[test]
fn binding_selectors_accept_names_and_indices() {
    let t = x86_64();
    let by_name = AbiBinding::from_toml(
        "isa = \"x86_64\"\nconv = \"c\"\n[pools]\nint = [\"RCX\", \"RDX\"]\n",
    )
    .unwrap();
    let by_index =
        AbiBinding::from_toml("isa = \"x86_64\"\nconv = \"c\"\n[pools]\nint = [1, 2]\n").unwrap();
    let a: Vec<u32> = by_name
        .resolve_pool("int", &t)
        .unwrap()
        .iter()
        .map(|r| r.index)
        .collect();
    let b: Vec<u32> = by_index
        .resolve_pool("int", &t)
        .unwrap()
        .iter()
        .map(|r| r.index)
        .collect();
    assert_eq!(a, b);
    assert_eq!(a, vec![1, 2]);
}

/// `Purpose` 的默认值是 `Normal`（未用到的标记不污染快照）。
#[test]
fn normal_purpose_is_the_default_and_not_printed() {
    let reg = registry();
    let p = plan(&reg, "x86_64", "win64", &one(i64_()));
    match arg0(&p) {
        Placement::Reg { purpose, .. } => assert_eq!(*purpose, Purpose::Normal),
        other => panic!("{other:?}"),
    }
}

/// `ArgLoc` 的序号就是形参位置（管线按它对齐调用方/被调方）。
#[test]
fn arg_indices_are_the_parameter_positions() {
    let reg = registry();
    let sig = Signature::new(
        vec![
            ("a".into(), i64_()),
            ("b".into(), f64_()),
            ("c".into(), ptr_()),
        ],
        None,
    );
    let p = plan(&reg, "riscv64", "lp64d", &sig);
    let idx: Vec<Option<usize>> = p.args.iter().map(|a: &ArgLoc| a.index).collect();
    assert_eq!(idx, vec![Some(0), Some(1), Some(2)]);
    assert_eq!(p.args[0].size, 8);
}

// ─────────────── 多值返回（v20 A6：`rets.len() > 1`）───────────────

/// **每个返回值各自分类、各自占一个返回寄存器**——这是"多值返回"的全部语义。
///
/// 为什么值得单独钉：旧实现把"第二个返回寄存器"写死成**类内号 1**（x86 的 RDX），
/// 换个 ISA 就错（riscv 的类内号 1 是 X1 = ra，返回槽是 X10/X11）。现在落点由绑定的
/// `ret_int`/`ret_float` 池给。
#[test]
fn multi_value_returns_take_one_register_each() {
    let reg = registry();

    // win64：两个独立标量 → RAX:RDX（与 forge-rustc 的 ScalarPair IR 形态一致）。
    {
        let sig = Signature::with_rets(vec![], vec![i64_(), i64_()]);
        match plan(&reg, "x86_64", "win64", &sig).ret {
            RetLoc::RegPair { lo, hi } => {
                assert_eq!((lo.name.as_str(), hi.name.as_str()), ("RAX", "RDX"))
            }
            other => panic!("{other:?}"),
        }
    }
    // lp64d：同一个签名在 riscv 上落到 X10:X11（**不是 X0:X1**）。
    {
        let sig = Signature::with_rets(vec![], vec![i64_(), i64_()]);
        match plan(&reg, "riscv64", "lp64d", &sig).ret {
            RetLoc::RegPair { lo, hi } => {
                assert_eq!((lo.name.as_str(), hi.name.as_str()), ("X10", "X11"))
            }
            other => panic!("{other:?}"),
        }
    }
    // aapcs64：**四个** f32 返回 → Q0..Q3（`RegGroup`；AAPCS64 的浮点返回池有 4 个槽）。
    {
        let sig = Signature::with_rets(vec![], vec![f32_(), f32_(), f32_(), f32_()]);
        match plan(&reg, "arm64", "aapcs64", &sig).ret {
            RetLoc::RegGroup { regs } => assert_eq!(
                regs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
                ["Q0", "Q1", "Q2", "Q3"]
            ),
            other => panic!("{other:?}"),
        }
    }
    // 混合类：int + float 各取自己那一池（Win64 按位置共享游标 ⇒ XMM1）。
    {
        let sig = Signature::with_rets(vec![], vec![i64_(), f64_()]);
        match plan(&reg, "x86_64", "win64", &sig).ret {
            RetLoc::RegPair { lo, hi } => {
                assert_eq!(
                    (lo.name.as_str(), hi.name.as_str()),
                    ("RAX", "XMM1"),
                    "浮点返回走自己的池，且位置游标与整数共享"
                )
            }
            other => panic!("{other:?}"),
        }
    }
}

/// 多值返回的**边界**同样是 fail-closed（明确拒绝，不猜落点）：
/// ① 池不够（Win64 的返回池只有 RAX:RDX，三个独立标量没有第三个返回寄存器）；
/// ② 分量是聚合（多槽类型属于"单值聚合"路径，不在多值返回里拆）。
#[test]
fn multi_value_returns_fail_closed_on_gaps() {
    let reg = registry();
    let t = target_for("x86_64").expect("合成目标");

    let three = Signature::with_rets(vec![], vec![i64_(), i64_(), i64_()]);
    let e = reg.plan(&t, "win64", &three).unwrap_err();
    assert!(matches!(e, AbiError::PoolExhausted { .. }), "{e:?}");

    let with_agg = Signature::with_rets(vec![], vec![i64_(), agg24()]);
    let e = reg.plan(&t, "win64", &with_agg).unwrap_err();
    assert!(matches!(e, AbiError::Unsupported { .. }), "{e:?}");
}

/// 变参形状与现行 reference 文档一致；历史归档不能继续作为生产契约。
/// （四份内置约定的 `va_list` 形态）必须与引擎实际算出来的 `AbiPlan` 逐格相同。
///
/// 这张表的价值在于它是"变参现在做到哪一步"的索引——写歪了就会把后来的人引错，
/// 所以用引擎输出钉住它（同 `schema_guard` 对键表的做法）。
#[test]
fn va_shapes_match_the_documented_table() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/reference/calling-conventions.md");
    let doc =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不到 {}：{e}", path.display()));

    // 表行：| `conv` | `形状预置名` | size | align | 只走栈/继续用寄存器 | `REG`/— |
    // 形状是**数据**（`hidden.va_list` 的预置名或显式表名），不再是枚举变体。
    let shape_name = |va: &forge_abi::plan::VaArea| va.shape.clone().unwrap_or_else(|| "—".into());

    // 命名 1 个 + 未命名 1 个：足以触发出 va_area 与 va_meta。
    let sig = Signature::new(vec![("a".into(), i64_()), ("b".into(), i64_())], None).variadic(1);

    let reg = registry();
    let cases = [
        ("win64", "x86_64"),
        ("sysv64", "x86_64"),
        ("aapcs64", "arm64"),
        ("lp64d", "riscv64"),
    ];

    let mut checked = 0usize;
    for (conv, isa) in cases {
        let p = plan(&reg, isa, conv, &sig);
        let va = p
            .va_area
            .as_ref()
            .unwrap_or_else(|| panic!("{conv}: 变参应有 va_area"));
        // 表行：`| \`conv\` | \`shape\` | size | align | 只走栈/继续用寄存器 | \`REG\`/— |`
        let row = doc
            .lines()
            .find(|l| l.starts_with(&format!("| `{conv}` |")))
            .unwrap_or_else(|| panic!("calling-conventions.md 缺 `{conv}` 形状一行"));
        let cells: Vec<&str> = row.split('|').map(|c| c.trim()).collect();
        let want = [
            format!("`{}`", shape_name(va)),
            va.size.to_string(),
            va.align.to_string(),
            if va.stack_only {
                "只走栈"
            } else {
                "继续用寄存器"
            }
            .to_string(),
        ];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(
                cells[2 + i],
                *w,
                "{conv} 第 {} 列：文档与引擎不一致（整行：{row}）",
                i + 1
            );
        }
        // va_meta 列：有寄存器就写名字（含反引号），否则 `—`。
        let want_meta = match p.hidden.variadic.first() {
            Some(m) => format!("`{}`", m.reg.name),
            None => "—".to_string(),
        };
        assert_eq!(
            cells[6], want_meta,
            "{conv} 的 va_meta 列：文档与引擎不一致（整行：{row}）"
        );
        checked += 1;
    }
    assert_eq!(checked, 4, "四份内置约定都要核对到");
}

/// **`va_list` 对象的形状**（v20 变参 Q3）：字段布局 + 寄存器保存区必须与 **psABI 的数字**
/// 逐条一致——`va_arg` 的游标按这些槽宽/偏移推进，算错就是**静默错值**（不是编译错误）。
///
/// 这里特意**不拿"寄存器类宽"当槽宽**：psABI 规定的是保存区的槽宽。实测教训：
/// 按绑定宽度算会得到 arm64 `128`（应 `192`：V 槽恒 16 字节）、riscv `96`（应 `128`）。
#[test]
fn va_object_layout_matches_the_psabi_numbers() {
    let reg = registry();
    let sig = Signature::new(vec![("a".into(), i64_())], None).variadic(1);
    // (约定, ISA, 字段 "名@偏移+宽", 保存区 (size, align, GP 数, FP 数, GP 槽宽, FP 槽宽))
    #[allow(clippy::type_complexity)]
    let cases: [(
        &str,
        &str,
        Vec<&str>,
        Option<(u32, u32, usize, usize, u32, u32)>,
    ); 4] = [
        (
            "win64",
            "x86_64",
            vec!["cursor@0+8"],
            Some((32, 8, 4, 0, 8, 0)),
        ),
        (
            "sysv64",
            "x86_64",
            vec![
                "gp_offset@0+4",
                "fp_offset@4+4",
                "overflow_arg_area@8+8",
                "reg_save_area@16+8",
            ],
            Some((176, 16, 6, 8, 8, 16)),
        ),
        (
            "aapcs64",
            "arm64",
            vec![
                "__stack@0+8",
                "__gr_top@8+8",
                "__vr_top@16+8",
                "__gr_offs@24+4",
                "__vr_offs@28+4",
            ],
            Some((192, 16, 8, 8, 8, 16)),
        ),
        (
            "lp64d",
            "riscv64",
            vec!["area@0+8"],
            // 保存区**只装整数参数寄存器**（v20 Q7，定本：*"integer argument registers"*）：
            // 8 个 GP 槽 × 8 = 64 字节，浮点槽数 0（LP64D 的变参浮点也按整数约定传）。
            Some((64, 8, 8, 0, 8, 8)),
        ),
    ];
    for (conv, isa, fields, save) in cases {
        let p = plan(&reg, isa, conv, &sig);
        let va = p
            .va_area
            .as_ref()
            .unwrap_or_else(|| panic!("{conv}: 变参应有 va_area"));
        let got: Vec<String> = va
            .fields
            .iter()
            .map(|f| format!("{}@{}+{}", f.name, f.offset, f.size))
            .collect();
        assert_eq!(got, fields, "{conv}: `va_list` 字段布局与 psABI 不一致");
        match save {
            None => assert!(
                va.save.is_none(),
                "{conv}: 该形态不需要寄存器保存区（未命名实参只在栈上）"
            ),
            Some((size, align, n_gp, n_fp, gp_slot, fp_slot)) => {
                let s = va
                    .save
                    .as_ref()
                    .unwrap_or_else(|| panic!("{conv}: 该形态需要寄存器保存区"));
                assert_eq!(
                    (s.size, s.align, s.slots.len()),
                    (size, align, n_gp + n_fp),
                    "{conv}: 保存区大小/对齐/槽数"
                );
                for (i, slot) in s.slots.iter().enumerate() {
                    let (want_off, want_size) = if i < n_gp {
                        (i as u32 * gp_slot, gp_slot)
                    } else {
                        (n_gp as u32 * gp_slot + (i - n_gp) as u32 * fp_slot, fp_slot)
                    };
                    assert_eq!(
                        (slot.offset, slot.size),
                        (want_off, want_size),
                        "{conv}: 第 {i} 个保存区槽（{}）的偏移/宽度",
                        slot.reg.name
                    );
                }
            }
        }
    }
}

/// **lp64d 的变参按 psABI 定本**（2026-10-01 核对 `riscv-cc.adoc` 原文后落地）。
///
/// 定本 `riscv-cc.adoc` 的「`va_list`, `va_start`, and `va_arg`」一节（issue #412 之后的版本）：
///
/// > The `va_list` type has the same representation as `void*` … formatted and aligned as variadic
/// > arguments passed on the stack according to the integer calling convention.
/// >
/// > … The function is then expected to construct a _varargs save area_ **immediately below the
/// > entry `sp`** and fill it with the entry values of all **integer argument registers** not used
/// > for named arguments, **in sequence**. The `va_list` value can then be initialized to the start
/// > of the varargs save area, and it will iterate through any variadic arguments passed via
/// > registers before continuing to variadic arguments passed on the stack, if any.
///
/// 以及「Hardware Floating-Point Calling Convention」一节：
///
/// > The remainder of this section applies only to **named** arguments.
/// > **Variadic arguments are passed according to the integer calling convention.**
///
/// 三件事互相咬合，缺一条就会**静默读错值**（这正是本守卫存在的理由）：
///
/// 1. **`va_list` ≡ `void*`**：`sizeof(va_list)` = 指针宽度（LP64D = 8）、单字段；
/// 2. **未命名实参走整数寄存器**（a0-a7，溢出上栈）⇒ `variadic_stack_only = false`；被调方把
///    未被命名形参用掉的**整数**参数寄存器按序存进**紧贴入口 `sp`** 的保存区 ⇒
///    `float_slot = 0` 与 `contiguous = true`；
/// 3. **变参的浮点也按整数约定传**（否则"单一线性游标"无从谈起：变参只有一个寄存器组）⇒
///    `variadic_classify` 给出一套不含浮点池的分类、浮点游标与整数游标同一条（`step = 8`）。
///
/// 出处：<https://github.com/riscv-non-isa/riscv-elf-psabi-doc/issues/412>
/// （2024-02 的 "Expand va_list description" 提交；本仓库 2026-10-01 直接核对该版本原文）。
/// **注意**：把形状改成 SysV 那种 `gp_offset`/`fp_offset`/`reg_save_area`/`stack_arg_area`
/// 四字段是**错的**——RISC-V 的 `va_list` 就是一个 `void*`。
#[test]
fn lp64d_variadic_arguments_follow_the_psabi() {
    let reg = registry();
    let rules = reg.rules("lp64d").expect("lp64d 已注册");
    let decl = rules
        .hidden
        .va_list
        .as_ref()
        .expect("lp64d 声明了 `va_list` 形状");
    assert_eq!(decl.preset_name(), Some("riscv_save_area"));
    let shape = decl.resolve().expect("预置名可解析");

    // ① `va_list` ≡ `void*`。
    assert_eq!(
        (shape.size, shape.align),
        (8, 8),
        "定本：`va_list` 与 `void*` 同表示 ⇒ LP64D 上 size = align = 8"
    );
    assert_eq!(
        shape.fields.len(),
        1,
        "定本：`va_list` 就是一个指针（单字段），不是 SysV 那种四字段结构"
    );

    // ② 未命名实参走寄存器 + 保存区只收整数类 + 紧贴入口 sp。
    assert!(
        !rules.variadic_stack_only,
        "定本：未命名实参走 a0-a7（溢出才上栈）⇒ `variadic_stack_only` 必须为 false"
    );
    let save = shape.save.expect("lp64d 有寄存器保存区");
    assert_eq!(
        save.float_slot, 0,
        "定本：保存区装的是 integer argument registers（浮点不占槽）"
    );
    assert!(save.contiguous, "定本：保存区紧贴入口 sp、与栈实参连续");
    assert_eq!(save.int_slot, 8, "LP64D 的整数槽宽 = XLEN = 8");

    // ③ 变参按整数约定分类 + 浮点游标与整数游标同一条。
    assert!(
        !rules.variadic_classify.is_empty(),
        "定本：变参实参按**整数**约定传 ⇒ `variadic_classify` 必须给出一套分类"
    );
    assert!(
        !rules.variadic_classify.iter().any(
            |r| matches!(&r.do_, ClassAction::Direct { pool, .. } if pool == &rules.float_pool)
        ),
        "变参分类里不该出现浮点池：{:?}",
        rules.variadic_classify
    );
    assert_eq!(
        shape.float_arg.step,
        Some(8),
        "浮点游标与整数游标同一条（8 字节槽）"
    );

    // 落到 plan 上再看一遍（数据自洽 + 引擎解析无误）：保存区 8 个整数槽、没有浮点槽。
    let sig = Signature::new(
        vec![("a".into(), i64_()), ("b".into(), i64_())],
        Some(i64_()),
    )
    .variadic(1);
    let p = plan(&reg, "riscv64", "lp64d", &sig);
    let va = p.va_area.as_ref().expect("变参应有 va_area");
    assert!(va.save_contiguous, "plan 里也要带上这条形状数据");
    let s = va.save.as_ref().expect("plan 里有保存区");
    assert_eq!(s.size, 64, "8 个整数参数寄存器 × 8");
    assert_eq!(s.slots.len(), 8, "只有整数池的 8 个寄存器");
    assert!(
        s.slots.iter().all(|sl| !sl.reg.name.starts_with('F')),
        "保存区里不该有 FPR 槽：{:?}",
        s.slots
    );
    assert_eq!(va.arg_rules.float.step, 8, "浮点取参步长 = 8");
}
