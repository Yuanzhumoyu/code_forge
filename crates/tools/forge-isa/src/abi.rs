//! `forge-isa abi` —— **调用约定的静态体检**（v20 A1）。
//!
//! 三件事，全部**不需要后端**（只读谱 + 数据）：
//!
//! | 命令 | 作用 |
//! | --- | --- |
//! | `abi list` | 列出内置约定与绑定（每份约定的关键事实、每个绑定的池） |
//! | `abi check <谱>` | 从谱建资源视图，对每个可用内置绑定规划代表签名，报告数据错误与规划缺口 |
//! | `abi plan <谱>` | 跑**一个**签名，打印 `AbiPlan` 的确定性文本 |
//!
//! 三条口径（与 `docs/reference/calling-conventions.md` 一致）：
//!
//! - **缺口不是错**：`MissingPool`/`Unsupported`/`PoolExhausted` 是
//!   当前规则或资源无法表达签名，默认只报 `GAP`；规划成功不保证指令可编码，
//!   `--strict` 才让它们决定退出码。**硬错**（`UnresolvedReg`/`BadRules`/`Parse`）
//!   一律退出 1——那是数据写错了。
//! - 退出码：`0` 成功（可能有缺口）、`1` 硬错或 `--strict` 下有缺口、`2` 用法错误。
//! - 寄存器目录与后端生成器共用投影；目录下标与编码号独立。
//!   绑定优先用寄存器名，整数选择子表示具名视图目录下标。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use forge_abi::{AbiError, AbiRegistry, AbiTarget, Elem, Signature, TyView, builtin};
use forge_isa_dsl::abi_view::{self, MachineView};

/// 主入口。`args` = 子命令之后的全部参数。
pub fn run(args: &[String], json: bool) -> Result<ExitCode, String> {
    match args.first().map(String::as_str) {
        Some("list") => cmd_list(json),
        Some("check") => cmd_check(&args[1..], json),
        Some("plan") => cmd_plan(&args[1..], json),
        Some(other) => Err(format!(
            "未知的 `abi` 子命令 `{other}`（可用：list / check / plan）"
        )),
        None => Err("`abi` 需要一个子命令（list / check / plan）".into()),
    }
}

// ─────────────────────────── abi list ───────────────────────────

fn cmd_list(json: bool) -> Result<ExitCode, String> {
    let reg = builtin::registry().map_err(|e| e.to_string())?;
    if json {
        let mut out = String::from("{\n  \"conventions\": [");
        for (i, name) in reg.conv_names().iter().enumerate() {
            let r = reg.rules(name).expect("已注册");
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\n    {{\"name\": {}, \"position\": \"{:?}\", \"stack_align\": {}, \"shadow_bytes\": {}, \
                 \"red_zone\": {}, \"variadic_stack_only\": {}, \"callee_saved\": {{\"pools\": [{}], \"includes_fp\": {}, \"includes_link\": {}}}, \
                 \"sret\": {}, \"va_list\": {}}}",
                q(name),
                r.position,
                r.stack_align,
                r.shadow_bytes,
                r.red_zone.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                r.variadic_stack_only,
                r.callee_saved.pools.iter().map(|p| q(p)).collect::<Vec<_>>().join(", "),
                r.callee_saved.includes_fp,
                r.callee_saved.includes_link,
                serde_json::to_string(&r.hidden.sret).map_err(|e| e.to_string())?,
                serde_json::to_string(&r.hidden.va_list).map_err(|e| e.to_string())?,
            ));
        }
        out.push_str("\n  ],\n  \"bindings\": [");
        for (i, (isa, conv)) in reg.binding_names().iter().enumerate() {
            let b = reg.binding(isa, conv).expect("已注册");
            if i > 0 {
                out.push(',');
            }
            let pools: Vec<String> = b
                .pools
                .iter()
                .map(|(k, v)| format!("{}: {}", q(k), v.len()))
                .collect();
            out.push_str(&format!(
                "\n    {{\"isa\": {}, \"conv\": {}, \"pools\": {{{}}}}}",
                q(isa),
                q(conv),
                pools.join(", ")
            ));
        }
        out.push_str("\n  ]\n}");
        println!("{out}");
        return Ok(ExitCode::SUCCESS);
    }

    println!("内置调用约定（{} 份）：", reg.conv_names().len());
    for name in reg.conv_names() {
        let r = reg.rules(name).expect("已注册");
        println!(
            "  {name:<8} 位置={:?} 栈对齐={} shadow={} 红区={} 变参走栈={} 保存池={:?} 保存fp={} 保存link={} sret={} va_list={:?}",
            r.position,
            r.stack_align,
            r.shadow_bytes,
            r.red_zone
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            r.variadic_stack_only,
            r.callee_saved.pools,
            r.callee_saved.includes_fp,
            r.callee_saved.includes_link,
            r.hidden
                .sret
                .iter()
                .map(|rule| {
                    let input = match &rule.input {
                        forge_abi::SretInput::Fixed(location) => {
                            format!("fixed {}[{}]", location.pool, location.slot)
                        }
                        forge_abi::SretInput::Stack { align } => align
                            .map(|align| format!("stack source-parameter align={align}"))
                            .unwrap_or_else(|| "stack source-parameter pointer-align".into()),
                        forge_abi::SretInput::SourceParameter {
                            pool,
                            start_align,
                            on_exhaustion,
                            fallback,
                        } => {
                            let fallback = match fallback {
                                forge_abi::SretFallback::Stack { align } => align
                                    .map(|align| format!("stack align={align}"))
                                    .unwrap_or_else(|| "stack pointer-align".into()),
                                forge_abi::SretFallback::Fixed(location) => {
                                    format!("fixed {}[{}]", location.pool, location.slot)
                                }
                                forge_abi::SretFallback::Reject => "reject".into(),
                            };
                            format!(
                                "source-parameter {pool} start={start_align:?} exhaustion={on_exhaustion:?} fallback={fallback}"
                            )
                        }
                    };
                    let mut text = format!("inreg={} {input}", rule.inreg);
                    if let Some(echo) = &rule.echo {
                        text.push_str(&format!(" → {}[{}]", echo.pool, echo.slot));
                    }
                    if rule.when != Default::default() {
                        text.push_str(&format!(" when={:?}", rule.when));
                    }
                    text
                })
                .collect::<Vec<_>>()
                .join("; "),
            r.hidden.va_list,
        );
        if let Some(note) = &r.note {
            println!("           备注：{note}");
        }
    }
    println!(
        "\n内置绑定（{} 份，随 crate 数据）：",
        reg.binding_names().len()
    );
    for (isa, conv) in reg.binding_names() {
        let b = reg.binding(&isa, &conv).expect("已注册");
        let pools: Vec<String> = b
            .pools
            .iter()
            .map(|(k, v)| format!("{k}={}", v.len()))
            .collect();
        println!("  {isa:<13} {conv:<8} {}", pools.join(" "));
    }
    println!("\n看某台机器做不做得到：forge-isa abi check isa/x86.toml");
    Ok(ExitCode::SUCCESS)
}

// ─────────────────────────── abi check ───────────────────────────

/// 体检结论的严重度。
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Gap,
    Error,
}

fn cmd_check(args: &[String], json: bool) -> Result<ExitCode, String> {
    let strict = args.iter().any(|a| a == "--strict");
    let (rest, conv_filter) = take_value(args, "--conv")?;
    let files: Vec<PathBuf> = rest
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .collect();
    if files.is_empty() {
        return Err("abi check 需要至少一个谱文件".into());
    }
    let reg = builtin::registry().map_err(|e| e.to_string())?;
    let mut hard = 0usize;
    let mut gaps = 0usize;
    let mut out_json: Vec<String> = Vec::new();

    for file in &files {
        let view = match abi_view::inspect(file) {
            Ok(v) => v,
            Err(msg) => {
                println!("{}: 谱读不了：\n{msg}", file.display());
                hard += 1;
                continue;
            }
        };
        let target = ViewTarget::new(&view);
        println!("== {} ({})", view.isa, file.display());
        println!(
            "   寄存器视图：{} 个；不可分配 {} 个；scratch {} 个；链接寄存器 {}",
            view.regs.len(),
            view.pinned.len(),
            view.scratch.len(),
            view.link
                .and_then(|i| view.reg_name(i).map(|s| s.to_string()))
                .unwrap_or_else(|| "-".into())
        );
        print_instructions(&view);
        for n in &view.notes {
            println!("   提示：{n}");
        }

        // 这台机器适配哪些内置绑定？
        let mut pairs: Vec<(String, String)> = reg
            .binding_names()
            .into_iter()
            .filter(|(isa, conv)| {
                *isa == view.isa && conv_filter.as_deref().is_none_or(|c| c == conv)
            })
            .collect();
        pairs.sort();
        if pairs.is_empty() {
            println!(
                "   ⚠ 没有与 ISA `{}` 匹配的内置绑定（--conv 可指定约定）",
                view.isa
            );
        }
        let probes = probe_corpus(&view);
        for (isa, conv) in pairs {
            let mut fatal_here = false;
            let mut gap_here: Vec<String> = Vec::new();
            for (label, sig) in &probes {
                match reg.plan(&target, &conv, sig) {
                    Ok(_) => {}
                    Err(e) => {
                        let line = format!("{conv}/{label}: {e}");
                        if level_of(&e) == Level::Error {
                            fatal_here = true;
                            hard += 1;
                            println!("   ✗ 硬错 {line}");
                        } else {
                            gaps += 1;
                            gap_here.push(line);
                        }
                    }
                }
            }
            // 绑定里的名字在这台机器上解析得动吗？（写错名字 = 硬错）
            let b = reg.binding(&isa, &conv).expect("已注册");
            for pool in b.pools.keys() {
                if let Err(e) = b.resolve_pool(pool, &target) {
                    fatal_here = true;
                    hard += 1;
                    println!("   ✗ 硬错 {conv} 的池 `{pool}`：{e}");
                }
            }
            // **变参自洽体检**（V5）：自相矛盾/缺数是硬错；"发射侧未物化"是已知状态（ℹ）。
            let (va_hard, va_info) = variadic_report(&reg, &target, &isa, &conv);
            for e in &va_hard {
                fatal_here = true;
                hard += 1;
                println!("   ✗ 硬错 {e}");
            }
            println!("   ℹ 变参 {va_info}");
            if fatal_here {
                out_json.push(format!(
                    "{{\"isa\": {}, \"conv\": {}, \"verdict\": \"error\"}}",
                    q(&isa),
                    q(&conv)
                ));
            } else if gap_here.is_empty() {
                println!("   ✓ {conv}：代表签名全部可规划（{} 条）", probes.len());
                out_json.push(format!(
                    "{{\"isa\": {}, \"conv\": {}, \"verdict\": \"ok\"}}",
                    q(&isa),
                    q(&conv)
                ));
            } else {
                println!(
                    "   ⚠ {conv}：{} 条缺口（fail-closed，不是错值）",
                    gap_here.len()
                );
                for g in &gap_here {
                    println!("       GAP {g}");
                }
                out_json.push(format!(
                    "{{\"isa\": {}, \"conv\": {}, \"verdict\": \"gap\", \"gaps\": {}}}",
                    q(&isa),
                    q(&conv),
                    gap_here.len()
                ));
            }
        }
    }

    if json {
        println!(
            "{{\"hard_errors\": {hard}, \"gaps\": {gaps}, \"results\": [{}]}}",
            out_json.join(", ")
        );
    }
    println!("\n合计：硬错 {hard}，规划缺口 {gaps}（实际编译仍须验证指令与帧能力）");
    if hard > 0 || (strict && gaps > 0) {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}

/// 指令声明逐条展示，不把控制流宽度、搬运方向或扩展条件折成一个最大位宽。
fn print_instructions(view: &MachineView) {
    println!(
        "   指令声明（{} 条；不代表完整编译支持）：",
        view.instructions.len()
    );
    for inst in &view.instructions {
        let roles = inst
            .roles
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let bits = inst
            .data_bits
            .map(|b| b.to_string())
            .unwrap_or_else(|| "—".into());
        let operands = inst
            .operands
            .iter()
            .map(|op| {
                let classes = op
                    .slot
                    .classes()
                    .unwrap_or_default()
                    .iter()
                    .map(|c| format!("{c:?}"))
                    .collect::<Vec<_>>()
                    .join("|");
                let registers = op
                    .slot
                    .registers
                    .as_ref()
                    .map(|r| format!(" registers={r:?}"))
                    .unwrap_or_default();
                format!(
                    "{}:{:?}/{:?}[{}]{registers}",
                    op.field, op.role, op.slot.kind, classes
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        println!(
            "     {} roles=[{roles}] data_bits={bits} requires=[{}] {operands}",
            inst.name,
            inst.requires.join(",")
        );
    }
}

/// 硬错 vs 缺口：数据写错是硬错，当前规则或寄存器池无法表达签名是规划缺口。
fn level_of(e: &AbiError) -> Level {
    match e {
        AbiError::UnresolvedReg { .. }
        | AbiError::BadRules { .. }
        | AbiError::Parse(_)
        | AbiError::StackLayout { .. } => Level::Error,
        AbiError::MissingPool { .. }
        | AbiError::PoolExhausted { .. }
        | AbiError::Unsupported { .. } => Level::Gap,
    }
}

/// **变参自洽体检**（V5/V6）：把"这份约定的变参在这台机器上处于什么状态"报成一句话 + 硬错。
///
/// 四条判据（口径见 `docs/reference/calling-conventions.md`）——按形状数据判，不按约定名分支：
///
/// 1. **形状名解析不动 = 硬错**：`hidden.va_list` 写了预置名就必须在内置表里（或直接写显式表）。
/// 2. **形状缺数 = 硬错**：`size`/`align` 要 > 0、且 size 是 align 的整数倍
///    （否则调用方不知道该开多大）。
/// 3. **自相矛盾 = 硬错**：地址游标允许寄存器实参时，保存区必须与栈实参连续，
///    或由调用方 home 区提供同样的连续布局，否则游标无法遍历这些实参。
/// 4. **池名解析不动 = 硬错**：元信息的目的池与统计池都必须在这台机器上存在。
fn variadic_report(
    reg: &AbiRegistry,
    target: &dyn AbiTarget,
    isa: &str,
    conv: &str,
) -> (Vec<String>, String) {
    let mut hard: Vec<String> = Vec::new();
    let Some(rules) = reg.rules(conv) else {
        return (hard, format!("{conv}：约定未注册"));
    };
    let h = &rules.hidden;
    // ④ 池名解析（写错名字/这台机器没有 ⇒ 硬错）
    let binding = reg.binding(isa, conv);
    for meta in &h.variadic {
        let source = match &meta.value {
            forge_abi::rules::VariadicSource::RegisterCount { pool }
            | forge_abi::rules::VariadicSource::RegisterSpan { pool } => Some(pool),
            _ => None,
        };
        for pool in std::iter::once(&meta.pool).chain(source) {
            if let Some(b) = binding
                && let Err(e) = b.resolve_pool(pool, target)
            {
                hard.push(format!(
                    "{conv}：hidden.variadic 引用池 `{pool}` 无法解析（{e}）"
                ));
            }
        }
    }
    // 变参的形状（数据）：没声明 ⇒ 该约定不支持变参。
    let Some(decl) = h.va_list.as_ref() else {
        return (
            hard,
            format!(
                "{conv}：没声明 `hidden.va_list`（形状）⇒ 不支持变参（变参签名会 fail-closed）"
            ),
        );
    };
    let Some(shape) = decl.resolve() else {
        hard.push(format!(
            "{conv}：`hidden.va_list` 引用了未知的预置形状 `{}`（写内置名，或直接写显式形状表）",
            decl.preset_name().unwrap_or("<explicit>")
        ));
        return (hard, format!("{conv}：变参形状无法解析"));
    };
    // ② 形状必须报数
    if shape.size == 0 || shape.align == 0 || shape.size % shape.align != 0 {
        hard.push(format!(
            "{conv}：`va_list` 形状的 size = {} / align = {} 不合法（都要 > 0，且 size 是 align 的整数倍）",
            shape.size, shape.align
        ));
    }
    // ③ 连续保存区位于入口 SP 之前；调用方 home 区位于栈实参之前。两者都可用线性
    // 地址游标遍历，但只有前者增加本地保存深度。home 的范围与槽布局由 ABI 计划
    // 校验器核对；此处只描述形状，不能把 frame_offset 当成本地 contiguous 的别名。
    let addr_only = shape.int_arg.base.is_none()
        && shape.int_arg.overflow.is_none()
        && shape.float_arg.base.is_none()
        && shape.float_arg.overflow.is_none();
    let contiguous_save = shape.save.is_some_and(|s| s.contiguous);
    let home_save = shape.save.is_some_and(|s| s.frame_offset.is_some());
    if addr_only && !rules.variadic_stack_only && !contiguous_save && !home_save {
        hard.push(format!(
            "{conv}：`va_list` 形状的游标就是栈地址（没有保存区/溢出区）但 \
             `variadic_stack_only = false` —— 未命名实参可能进寄存器，游标指不到\
             （需声明连续保存区或调用方 home 区：见 `VaSaveDecl`）"
        ));
    }
    // ③b **可疑组合**（2026-10-01 加，写进 `ℹ` 行、不改退出码）：声明了**寄存器保存区**却让未命名
    // 实参**只走栈**——保存区的存在本身就意味着"未命名实参可以进寄存器、由被调方存下来"
    // （AAPCS64 的 `__gr_offs`/`__vr_offs`、RISC-V 的 vararg save area 都是这个模型）。
    // 这种组合是**自洽但可能不符合 psABI 定本**的写法：我们自己的调用方/被调方按同一份约定
    // 对齐时能跑，与外部编译器互调会错。实测先例：lp64d 曾如此，照定本核对后确认不符
    // （历史经过见 `docs/archive/varargs-plan.md` §5；当前 AAPCS64/RISC-V 均允许寄存器实参）。
    let suspect = shape.save.is_some() && rules.variadic_stack_only;
    let name = decl.preset_name().unwrap_or("<explicit>");
    let kind = if addr_only && home_save {
        "调用方 home 保存区 + 线性游标"
    } else if addr_only && contiguous_save {
        // 线性游标 + 紧贴入口 sp 的保存区：psABI 的"单一线性游标"形态（RISC-V）。
        "保存区（与栈实参连续）+ 线性游标"
    } else if addr_only {
        "栈式游标（va_list = 栈上实参游标）"
    } else if shape.save.is_some() {
        "寄存器保存区 + 溢出区"
    } else {
        "带溢出区（无保存区）"
    };
    let fields = shape
        .fields
        .iter()
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>()
        .join("/");
    let info = format!(
        "{conv}：形状 `{name}`（{kind}）——对象 {} 字节/对齐 {}、字段 {fields}；\
         取参规则按数据展开（v20 V6）{}",
        shape.size,
        shape.align,
        if suspect {
            "；⚠ 声明了保存区却让未命名实参**只走栈**——自洽但**可能不符合 psABI 定本**，\
             与外部编译器互调会错（先例与接法见 docs/archive/varargs-plan.md §5）"
        } else {
            ""
        }
    );
    (hard, info)
}

/// `check` 的代表签名：每个分类分支一条（与 `forge-abi` 的快照语料同源思路，
/// 但这里独立成表——CLI 不该依赖测试里的语料）。
fn probe_corpus(view: &MachineView) -> Vec<(String, Signature)> {
    // 只控制耗尽探针的参数数目；去重后的编码号避免多宽度视图放大语料。
    let register_count = view
        .regs
        .iter()
        .map(|r| r.slot)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        .max(1) as u32;
    let (i8v, i32v, i64v, f32v, f64v, ptrv) = (
        TyView::int(1, 1),
        TyView::int(4, 4),
        TyView::int(8, 8),
        TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
        TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
        // 与 abi plan 的类型解析使用同一目标地址宽度；GPR 容量不代表指针宽度。
        TyView::ptr(u32::from(view.address_bits).div_ceil(8)),
    );
    let v128 = TyView::vector(
        Elem::Float {
            format: forge_ir::ir::types::FloatFmt::F32,
        },
        4,
        4,
    );
    let v256 = TyView::vector(
        Elem::Float {
            format: forge_ir::ir::types::FloatFmt::F32,
        },
        8,
        4,
    );
    let agg_ii = TyView::agg(8, vec![i64v.clone(), i64v.clone()]);
    let hfa1 = TyView::agg(4, vec![f32v.clone()]);
    let hfa2 = TyView::agg(4, vec![f32v.clone(), f32v.clone()]);
    let hfa4 = TyView::agg(
        4,
        vec![f32v.clone(), f32v.clone(), f32v.clone(), f32v.clone()],
    );
    let agg24 = TyView::agg(1, vec![i8v.clone(); 24]);
    let many: Vec<(String, TyView)> = (0..register_count + 2)
        .map(|i| (format!("a{i}"), i64v.clone()))
        .collect();

    let mut out: Vec<(String, Signature)> = Vec::new();
    let mut add = |label: &str, params: Vec<(String, TyView)>, ret: Option<TyView>| {
        out.push((label.to_string(), Signature::new(params, ret)));
    };
    let a1 = |ty: TyView| vec![("a".to_string(), ty)];
    add("void", vec![], None);
    add("i32", a1(i32v.clone()), Some(i32v));
    add("i64", a1(i64v.clone()), Some(i64v.clone()));
    add("ptr", a1(ptrv.clone()), Some(ptrv.clone()));
    add("f32", a1(f32v.clone()), Some(f32v));
    add("f64", a1(f64v.clone()), Some(f64v.clone()));
    add("vec16", a1(v128.clone()), Some(v128));
    add("vec32", a1(v256.clone()), Some(v256));
    add("agg16", a1(agg_ii.clone()), Some(agg_ii));
    add("agg24", a1(agg24.clone()), Some(agg24));
    add("hfa1", a1(hfa1.clone()), Some(hfa1));
    add("hfa2", a1(hfa2.clone()), Some(hfa2));
    add("hfa4", a1(hfa4.clone()), Some(hfa4));
    add("many_args", many, None);
    add(
        "variadic",
        vec![("fmt".to_string(), ptrv), ("x".to_string(), f64v)],
        None,
    );
    // 最后一条是真变参（`fixed = 1`）。
    if let Some(last) = out.last_mut()
        && last.0 == "variadic"
    {
        last.1 = last.1.clone().variadic(1);
    }
    out
}

// ─────────────────────────── abi plan ───────────────────────────

fn cmd_plan(args: &[String], json: bool) -> Result<ExitCode, String> {
    let (rest, conv) = take_value(args, "--conv")?;
    let (rest, sig_text) = take_value(&rest, "--sig")?;
    let (rest, variadic) = take_value(&rest, "--variadic")?;
    let files: Vec<PathBuf> = rest
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .collect();
    let [file] = files.as_slice() else {
        return Err("abi plan 需要恰好一个谱文件".into());
    };
    let Some(conv) = conv else {
        return Err("abi plan 需要 `--conv <约定名>`（如 win64；`abi list` 可看全部）".into());
    };
    let Some(sig_text) = sig_text else {
        return Err("abi plan 需要 `--sig \"i64, f64 -> i64\"`".into());
    };
    let view = abi_view::inspect(file).map_err(|m| format!("谱读不了：\n{m}"))?;
    let target = ViewTarget::new(&view);
    let mut sig = parse_sig(&sig_text, target.addr_bytes())?;
    if let Some(n) = variadic {
        let n: usize = n
            .parse()
            .map_err(|_| format!("`--variadic` 需要整数（命名参数个数），得到 `{n}`"))?;
        sig = sig.variadic(n);
    }
    let reg = builtin::registry().map_err(|e| e.to_string())?;
    match reg.plan(&target, &conv, &sig) {
        Ok(plan) => {
            if json {
                println!(
                    "{{\"isa\": {}, \"conv\": {}, \"plan\": {}}}",
                    q(&view.isa),
                    q(&conv),
                    q(&plan.to_text())
                );
            } else {
                println!("# {} / {conv} / {}", view.isa, sig_text);
                print!("{}", plan.to_text());
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            println!("{conv}: {e}");
            Ok(ExitCode::from(1))
        }
    }
}

/// `--sig` 的语法：逗号分隔的类型列表，`->` 之后是返回类型（可省）。
///
/// | 写法 | 类型 |
/// | --- | --- |
/// | `i8`/`i16`/`i32`/`i64`/`i128` | 整数（按名字给宽度） |
/// | `f16`/`bf16`/`f32`/`f64`/`f128`/`f<exp>_<mant>` | 精确浮点格式 |
/// | `ptr` | 指针（宽度 = 本机地址宽） |
/// | `v<N>` | 向量，N 字节、`f32` 元素 |
/// | `agg<N>` | 不透明聚合 N 字节（整数成员 → **不是 HFA**） |
/// | `hfa<N>` | N 个 `f32` 的同质浮点聚合 |
/// | `hf64<N>` | N 个 `f64` 的同质浮点聚合 |
///
/// 参数可以带名字：`a:i64`（只影响报告可读性）。
fn parse_sig(text: &str, addr_bytes: u32) -> Result<Signature, String> {
    let (params_text, ret_text) = match text.split_once("->") {
        Some((a, b)) => (a, b.trim()),
        None => (text, ""),
    };
    let mut params: Vec<(String, TyView)> = Vec::new();
    for (i, raw) in params_text
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        let (name, ty) = match raw.split_once(':') {
            Some((n, t)) => (n.trim().to_string(), t.trim()),
            None => (format!("a{i}"), raw),
        };
        params.push((name, parse_ty(ty, addr_bytes)?));
    }
    let ret = if ret_text.is_empty() {
        None
    } else {
        Some(parse_ty(ret_text, addr_bytes)?)
    };
    Ok(Signature::new(params, ret))
}

fn parse_ty(t: &str, addr_bytes: u32) -> Result<TyView, String> {
    let bad = || format!("看不懂的类型 `{t}`（见 abi plan --help 的类型表）");
    if let Some(rest) = t.strip_prefix('i') {
        if let Ok(bits) = rest.parse::<u32>()
            && bits > 0
            && bits % 8 == 0
        {
            return Ok(TyView::int(bits / 8, bits / 8));
        }
        return Err(bad());
    }
    if t.starts_with('f') || t == "bf16" {
        use forge_ir::ir::types::FloatFmt;
        let format = match t {
            "f16" => FloatFmt::F16,
            "bf16" => FloatFmt::BF16,
            "f32" => FloatFmt::F32,
            "f64" => FloatFmt::F64,
            "f128" => FloatFmt::F128,
            _ => {
                let (exp, mant) = t
                    .strip_prefix('f')
                    .and_then(|s| s.split_once('_'))
                    .ok_or_else(bad)?;
                FloatFmt::new(
                    exp.parse().map_err(|_| bad())?,
                    mant.parse().map_err(|_| bad())?,
                )
            }
        };
        let bits = format.checked_total_bits().ok_or_else(bad)?;
        // CLI 合成布局使用自然二幂对齐；格式身份不由这个对象布局反推。
        let bytes = u32::from(bits).div_ceil(8);
        return Ok(TyView::float(format, bytes, bytes.next_power_of_two()));
    }
    if t == "ptr" {
        return Ok(TyView::ptr(addr_bytes.max(1)));
    }
    if let Some(rest) = t.strip_prefix('v') {
        if let Ok(bytes) = rest.parse::<u32>()
            && bytes > 0
            && bytes % 4 == 0
        {
            return Ok(TyView::vector(
                Elem::Float {
                    format: forge_ir::ir::types::FloatFmt::F32,
                },
                bytes / 4,
                4,
            ));
        }
        return Err(format!("`v<N>` 的 N 要是 4 的倍数（f32 元素），得到 `{t}`"));
    }
    if let Some(rest) = t.strip_prefix("hf64") {
        let n: u32 = rest.parse().map_err(|_| bad())?;
        return Ok(TyView::agg(
            8,
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); n as usize],
        ));
    }
    if let Some(rest) = t.strip_prefix("hfa") {
        let n: u32 = rest.parse().map_err(|_| bad())?;
        return Ok(TyView::agg(
            4,
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); n as usize],
        ));
    }
    if let Some(rest) = t.strip_prefix("agg") {
        let bytes: u32 = rest.parse().map_err(|_| bad())?;
        return Ok(opaque_agg(bytes));
    }
    Err(bad())
}

/// 不透明聚合：`n/8` 个 `i64` + 余下的 `i8`（成员宽度不同 ⇒ **不是** HFA）。
fn opaque_agg(bytes: u32) -> TyView {
    let mut members = vec![TyView::int(8, 8); (bytes / 8) as usize];
    if !bytes.is_multiple_of(8) {
        members.push(TyView::int(1, 1));
    }
    if members.is_empty() {
        members.push(TyView::int(1, 1));
    }
    TyView::agg(bytes.clamp(1, 8), members)
}

// ─────────────────────────── 谱 → AbiTarget ───────────────────────────

/// `MachineView` 的 `AbiTarget` 适配器：**只答能力，不答约定**。
struct ViewTarget {
    topology: forge_ir::RegTopology,
    isa: String,
    names: Vec<String>,
    alias: BTreeMap<String, u32>,
    physical: Vec<forge_ir::PReg>,
    pinned: Vec<u32>,
    allocatable: Vec<u32>,
    allocations: Vec<forge_ir::PReg>,
    scratch: Vec<u32>,
    link: Option<u32>,
    addr_bytes: u32,
}

impl ViewTarget {
    fn new(view: &MachineView) -> Self {
        let class = |s: &str| forge_ir::RegClass::from_name(s).expect("validated register class");
        Self {
            isa: view.isa.clone(),
            topology: forge_ir::RegTopology::new(view.storage.iter().map(|s| {
                (
                    forge_ir::PReg::new(s.slot, class(&s.class)),
                    forge_ir::RegStorage::new(
                        forge_ir::RegRegion::new(s.resource, s.value[0], s.value[1]),
                        forge_ir::RegRegion::new(s.resource, s.write[0], s.write[1]),
                    ),
                )
            }))
            .expect("validated DSL physical topology"),
            names: view.regs.iter().map(|r| r.name.clone()).collect(),
            alias: view.names.clone(),
            physical: view
                .regs
                .iter()
                .map(|r| forge_ir::PReg::new(r.slot, class(&r.class)))
                .collect(),
            pinned: view.pinned.clone(),
            allocatable: view
                .regs
                .iter()
                .filter(|r| r.allocatable)
                .map(|r| r.index)
                .collect(),
            allocations: view
                .allocations
                .iter()
                .map(|(c, n)| forge_ir::PReg::new(*n, class(c)))
                .collect(),
            scratch: view.scratch.clone(),
            link: view.link,
            addr_bytes: u32::from(view.address_bits).div_ceil(8),
        }
    }
    fn addr_bytes(&self) -> u32 {
        self.addr_bytes
    }
}

impl AbiTarget for ViewTarget {
    fn register_topology(&self) -> forge_ir::RegTopology {
        self.topology.clone()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.addr_bytes)
    }
    fn isa_name(&self) -> &str {
        &self.isa
    }
    fn reg_count(&self) -> u32 {
        self.physical.len() as u32
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        self.names.get(index as usize).cloned()
    }
    fn reg_class(&self, index: u32) -> forge_ir::RegClass {
        self.physical[index as usize].class
    }
    fn reg_slot(&self, index: u32) -> u32 {
        self.physical[index as usize].num
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        self.alias.get(name).copied()
    }
    fn pinned(&self, index: u32) -> bool {
        index as usize >= self.physical.len() || self.pinned.contains(&index)
    }
    fn allocatable(&self) -> Vec<u32> {
        self.allocatable.clone()
    }
    fn allocatable_views(&self) -> Vec<forge_ir::PReg> {
        self.allocations.clone()
    }
    fn spill_scratch(&self) -> Vec<u32> {
        self.scratch.clone()
    }
    fn link_reg(&self) -> Option<u32> {
        self.link
    }
}

// ─────────────────────────── 小工具 ───────────────────────────

/// 取 `--flag <值>`；返回 (剩余参数, 值)。
fn take_value(args: &[String], flag: &str) -> Result<(Vec<String>, Option<String>), String> {
    let mut rest = Vec::new();
    let mut value = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let Some(v) = args.get(i + 1) else {
                return Err(format!("`{flag}` 需要一个取值"));
            };
            value = Some(v.clone());
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    Ok((rest, value))
}

fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_abi::registry::AbiRegistry;

    #[test]
    fn signature_float_syntax_preserves_format_and_rejects_ambiguous_widths() {
        use forge_ir::ir::types::FloatFmt;
        for (name, format) in [
            ("f16", FloatFmt::F16),
            ("bf16", FloatFmt::BF16),
            ("f7_16", FloatFmt::new(7, 16)),
            ("f128", FloatFmt::F128),
        ] {
            let view = parse_ty(name, 2).unwrap();
            assert_eq!(view.kind, forge_abi::TyKind::Float { format });
            assert_eq!(view.size, u32::from(format.total_bits()).div_ceil(8));
            assert!(view.align.is_power_of_two());
        }
        for invalid in ["f0", "f24", "f80", "f1_6", "f8_0", "f255_65535"] {
            assert!(parse_ty(invalid, 2).is_err(), "{invalid}");
        }
    }

    #[test]
    fn probes_and_signature_parser_share_the_target_pointer_layout() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../isa/arm64.toml");
        let mut view = abi_view::inspect(&path).unwrap();
        // 保持 GPR 为 64 位，只改变地址模型，防止又从寄存器容量推导指针布局。
        for bits in [8, 16, 32, 64] {
            view.address_bits = bits;
            let target = ViewTarget::new(&view);
            assert_eq!(target.reg_class(target.reg_index("X0").unwrap()).bits(), 64);
            let pointer = TyView::ptr(u32::from(bits) / 8);
            assert_eq!(target.pointer_layout(), pointer);
            let probes = probe_corpus(&view);
            let sig = &probes.iter().find(|(name, _)| name == "ptr").unwrap().1;
            assert_eq!(sig.params[0].1, pointer);
            assert_eq!(sig.ret(), Some(&pointer));
            let variadic = &probes
                .iter()
                .find(|(name, _)| name == "variadic")
                .unwrap()
                .1;
            assert_eq!(variadic.params[0].1, pointer);
            let parsed = parse_sig("ptr -> ptr", target.addr_bytes()).unwrap();
            assert_eq!(parsed.params[0].1, pointer);
            assert_eq!(parsed.ret(), Some(&pointer));
        }
    }

    /// 只为 `variadic_report` 服务的**最小**目标：池解析只在声明了变参协议值
    /// 池时才走到，其余方法不会被调用（返回空/None 即可）。
    struct StubTarget;

    impl AbiTarget for StubTarget {
        fn register_topology(&self) -> forge_ir::RegTopology {
            Default::default()
        }
        fn pointer_layout(&self) -> TyView {
            TyView::ptr(8)
        }
        fn isa_name(&self) -> &str {
            "stub_isa"
        }
        fn reg_count(&self) -> u32 {
            0
        }
        fn reg_name(&self, _i: u32) -> Option<String> {
            None
        }
        fn reg_class(&self, _i: u32) -> forge_ir::RegClass {
            forge_ir::RegClass::GPR(8)
        }
        fn reg_slot(&self, i: u32) -> u32 {
            i
        }
        fn reg_index(&self, _n: &str) -> Option<u32> {
            None
        }
        fn pinned(&self, _i: u32) -> bool {
            false
        }
        fn allocatable(&self) -> Vec<u32> {
            Vec::new()
        }
    }

    fn reg_with(rules: &str, binding: Option<&str>) -> AbiRegistry {
        // 从内置起步：自定义约定用 `parent = "c"`，父规则必须已注册。
        let mut reg = forge_abi::builtin::registry().expect("内置注册表");
        reg.insert_rules_toml(rules).expect("注册规则");
        if let Some(b) = binding {
            reg.insert_binding_toml(b).expect("注册绑定");
        }
        reg
    }

    /// 形状的游标就是栈地址（没有基址/溢出区）却允许未命名实参进寄存器 ⇒ **硬错**。
    #[test]
    fn variadic_report_flags_stack_pointer_contradiction() {
        let reg = reg_with(
            r#"
name = "bad_contradiction"
parent = "c"
variadic_stack_only = false
hidden = { va_list = "win64_stack" }
"#,
            None,
        );
        let (hard, info) = variadic_report(&reg, &StubTarget, "stub_isa", "bad_contradiction");
        assert_eq!(hard.len(), 1, "{hard:?}");
        assert!(
            hard[0].contains("variadic_stack_only") && hard[0].contains("指不到"),
            "{}",
            hard[0]
        );
        assert!(info.contains("栈式游标"), "{info}");
    }

    /// 形状的 `size` 不是 `align` 的整数倍 ⇒ **硬错**（调用方不知道该开多大）。
    #[test]
    fn variadic_report_flags_bad_sizes() {
        let reg = reg_with(
            r#"
name = "bad_sizes"
parent = "c"
variadic_stack_only = true
hidden = { va_list = { size = 7, align = 8, fields = [{ name = "cursor", offset = 0, size = 8 }], int_arg = { cursor = "cursor" }, float_arg = { cursor = "cursor" } } }
"#,
            None,
        );
        let (hard, _) = variadic_report(&reg, &StubTarget, "stub_isa", "bad_sizes");
        assert_eq!(hard.len(), 1, "{hard:?}");
        assert!(hard[0].contains("size"), "{}", hard[0]);
    }

    /// 预置形状名写错 ⇒ **硬错**（不猜、不静默当"不支持变参"）。
    #[test]
    fn variadic_report_flags_unknown_preset() {
        let reg = reg_with(
            r#"
name = "bad_preset"
parent = "c"
variadic_stack_only = true
hidden = { va_list = "not_a_shape" }
"#,
            None,
        );
        let (hard, _) = variadic_report(&reg, &StubTarget, "stub_isa", "bad_preset");
        assert_eq!(hard.len(), 1, "{hard:?}");
        assert!(hard[0].contains("not_a_shape"), "{}", hard[0]);
    }

    /// 元信息引用的池在这台机器上没有 ⇒ **硬错**（与绑定里其它池同一条口径）。
    #[test]
    fn variadic_report_flags_unresolvable_meta_pool() {
        let reg = reg_with(
            r#"
name = "bad_meta"
parent = "c"
variadic_stack_only = true
hidden = { va_list = "win64_stack", variadic = [{ pool = "nope_pool", carrier = { integer = { bits = 8 } }, value = { kind = "constant", bytes = [0] } }] }
"#,
            Some(
                r#"
isa = "stub_isa"
conv = "bad_meta"
[pools]
int = ["RAX"]
"#,
            ),
        );
        let (hard, _) = variadic_report(&reg, &StubTarget, "stub_isa", "bad_meta");
        assert_eq!(hard.len(), 1, "{hard:?}");
        assert!(hard[0].contains("hidden.variadic"), "{}", hard[0]);
    }

    /// 需要**寄存器保存区**的形态：只进 info（已知状态，不是错），不影响退出码。
    #[test]
    fn variadic_report_marks_save_area_as_info_only() {
        let reg = reg_with(
            r#"
name = "save_area"
parent = "c"
variadic_stack_only = false
hidden = { va_list = "sysv_reg_save" }
"#,
            None,
        );
        let (hard, info) = variadic_report(&reg, &StubTarget, "stub_isa", "save_area");
        assert!(hard.is_empty(), "{hard:?}");
        assert!(
            info.contains("寄存器保存区") && info.contains("取参规则"),
            "{info}"
        );
    }

    /// 不支持变参的约定：如实说"会 fail-closed"，照样不算硬错。
    #[test]
    fn variadic_report_marks_none_kind() {
        let reg = reg_with(
            r#"
name = "no_va"
parent = "c"
"#,
            None,
        );
        let (hard, info) = variadic_report(&reg, &StubTarget, "stub_isa", "no_va");
        assert!(hard.is_empty(), "{hard:?}");
        assert!(info.contains("不支持变参"), "{info}");
    }
}
