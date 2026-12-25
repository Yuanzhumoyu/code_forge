//! v20 A3b-2b-2a / 2b-2b 结构不变量：**收参由生成器发射，谱不再定义调用约定**。
//!
//! 收参的来源寄存器以前是**生成器自己数**出来的（"第几个 int 槽"、`sret` 偏移、
//! 按位置还是按类）——三处硬编码对不上就出错（旧实现里 sret 永远取首 int 槽）。
//! v20 改成读 `AllocResult::call_layout`（**就是 `AbiPlan` 本身**，v23 M2 起不再有运行时
//! 镜像），本文件钉住四件事：
//!
//! 1. **布局路径确实发射**（三份发行谱都有），且 `__layout_ok` / `call_layout` 与
//!    寄存器落点访问器存在，栈参数必须先在 IR 中物化；
//! 2. **统一能力入口**：寄存器接收不再按整数／浮点分类选择默认物理视图；
//! 3. **`@move_args` 已从谱面撤出**：写了它必须明确报错（不是静默忽略），
//!    而**缺席的序言模板**照样发射收参；
//! 4. **位置**：收参在 callee-saved 保存及局部帧分配之后；
//!    保存区自身可先调整 SP（顺序错了会保存实参值而不是调用者的寄存器值）。

use std::path::Path;

use forge_isa_dsl::{ExpandOptions, Parts, expand_file, read_isa_file, validate_source};

const SPECS: [(&str, &str); 3] = [
    ("x86", "isa/x86.toml"),
    ("riscv64", "isa/riscv64.toml"),
    ("arm64", "isa/arm64.toml"),
];

/// 夹具：`[emit.prologue]` 已删除（收参不靠模板）。
const FIXTURE_NO_PROLOGUE: &str = "crates/backend/forge-codegen/tests/isa/demo.toml";

fn text_of(path: &str) -> String {
    let opts = ExpandOptions {
        spec_tests: false,
        name: None,
        parts: Parts::all(),
        params: Default::default(),
        host_abi: None,
        default_abi_target: None,
        runtime_symbols: None,
    };
    expand_file(path, &opts)
        .unwrap_or_else(|e| panic!("展开 {path} 失败：{e}"))
        .to_string()
}

/// 三份发行谱都发射布局路径；缺少物化时明确拒绝。
#[test]
fn move_args_emits_the_layout_driven_receive_path() {
    for (name, path) in SPECS {
        let text = text_of(path);
        for needle in ["__layout_ok", "call_layout", "as_reg"] {
            assert!(
                text.contains(needle),
                "{name}: 生成物里没有 `{needle}`——布局驱动的收参没发射"
            );
        }
        // 栈参数已由普通 Load/Fload 物化；遗漏物化必须拒绝，不能恢复固定宽度读栈。
        assert!(
            text.contains("入口必须先按原始 ABI 计划物化为寄存器参数"),
            "{name}: 缺少入口物化契约检查"
        );
    }
}

/// 布局路径保留完整物理身份，不能按类别标签决定是否有接收能力。
///
/// 反向指标同样重要——"接了但按 ISA 名分支"等于把别家的约定写回生成器。
#[test]
fn the_layout_path_stays_machine_neutral() {
    let text = text_of("isa/x86.toml");
    let start = text.rfind("__layout_ok").expect("布局判定");
    let end = text[start..]
        .find("fn emit_epilogue")
        .map(|o| start + o)
        .unwrap_or(text.len());
    let block = &text[start..end];
    for needle in ["make_reg_move", "MoveOperand :: Physical", "scratch_regs"] {
        assert!(
            block.contains(needle),
            "布局路径缺少统一能力入口 {needle}，实际片段：{block:.600}"
        );
    }
    // 入口只读计划及机器能力，不恢复寄存器名表或按类别挑默认视图的分支。
    for needle in [
        "int_regs",
        "float_regs",
        "is_int ()",
        "is_fp ()",
        "__DEFAULT_FPR_CLASS",
        "__DEFAULT_GPR_CLASS",
    ] {
        assert!(
            !block.contains(needle),
            "布局路径里出现了 `{needle}`——那是 [abi] 表的产物，布局路径应只读布局"
        );
    }
}

/// **序/尾声模板与伪指令已从谱面撤出**：写回去必须**明确报错**（静默忽略 = "谱里写了
/// 却没人读"，正是这次重设计要消灭的东西）。
#[test]
fn writing_a_prologue_template_again_is_rejected() {
    let src = read_isa_file("isa/x86.toml").expect("读 x86 谱").0;
    // 恢复"手写序言"的写法：加回 `[emit.prologue]`（含当初的伪指令）。
    let mutated = format!(
        "{src}\n[emit.prologue]\ninsts = [\"PUSH RBP\", \"@push_callee\", \"@frame_alloc\"]\n"
    );
    let errs = validate_source(&mutated, Path::new("x86_prologue_again.toml"))
        .expect_err("序言模板已删除，写回去必须被拒绝");
    let joined = errs.join("\n");
    assert!(
        joined.contains("prologue"),
        "错误应点名 `prologue`（哪一段写错了）：{joined}"
    );
}

/// **序言模板缺席也要发射收参**（收参不由模板决定）：夹具的 `[emit.prologue]` 已删除。
#[test]
fn a_spec_without_a_prologue_template_still_receives_its_arguments() {
    let text = text_of(FIXTURE_NO_PROLOGUE);
    for needle in ["__layout_ok", "param_vregs"] {
        assert!(
            text.contains(needle),
            "缺席序言模板的谱必须仍然发射收参（生成器插入），生成物里没有 `{needle}`"
        );
    }
}

/// **位置**：收参前必须保存旧值并分配局部帧，SP 相对槽使用最终 SP 坐标。
///
/// 顺序错了不是风格问题：保存若发生在收参之后，保存下来的是**实参值**而不是调用者的
/// 寄存器值，尾声恢复时会毁掉调用者的寄存器。
#[test]
fn the_receive_lands_after_the_saves_and_the_frame_alloc() {
    let text = text_of("isa/x86.toml");
    let start = text
        .rfind("fn emit_prologue")
        .expect("生成物里没有 emit_prologue");
    let end = text[start..]
        .find("fn emit_epilogue")
        .map(|i| start + i)
        .expect("生成物里没有 emit_epilogue");
    let body = &text[start..end];
    let recv = body.find("__layout_ok").expect("序言里没有收参");
    // Save 事件在实际写入之后发射，同时覆盖 push 和显式分配槽后的 store。
    // 只检查最后一个 push 会漏掉混合保存区中后续的浮点／向量保存。
    let last_save = body
        .rfind("CfiEvent :: Save")
        .expect("序言里没有 callee-saved 的保存事件");
    assert!(
        last_save < recv,
        "收参排在 callee-saved 保存之前（save @ {last_save} > 收参 @ {recv}）——\
         保存的会是实参值而不是调用者的寄存器值"
    );
    // 同一条减 SP 指令也用于收参前的保存区；应按调整量识别局部帧分配，
    // 不能把首条 SUB 当作局部帧的起点，也不能仅找收参之后的 SUB 放过错序。
    let frame_alloc = body
        .find("let __total_alloc = __gap + i64 :: from (__frame_size)")
        .expect("序言里没有按局部帧大小分配的栈调整");
    assert!(
        frame_alloc < recv,
        "收参应排在帧分配之后（收参 @ {recv} < 帧分配 @ {frame_alloc}）"
    );
}

/// **A4 反回潮**：四份发行谱 + 夹具的 TOML 里**不许再有**序/尾声模板与伪指令——
/// 它们是调用约定的事，写回谱里必须被抓住（哪怕生成器碰巧还能跑）。
#[test]
fn no_spec_writes_prologue_templates_or_pseudo_instructions_any_more() {
    // 注意路径基准：`std::fs` 相对**本 crate 目录**，而 `expand_file`/`read_isa_file`
    // 走仓库根解析（两者差一层 `../../`）。
    let mut specs: Vec<String> = [
        "../../../isa/x86.toml",
        "../../../isa/riscv64.toml",
        "../../../isa/arm64.toml",
    ]
    .iter()
    .map(|p| (*p).to_string())
    .collect();
    specs.extend(
        forge_test_model::filesystem::read_dir(std::path::Path::new(
            "../../backend/forge-codegen/tests/isa",
        ))
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .filter(|p| p.ends_with(".toml")),
    );
    for path in specs {
        let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读 {path} 失败：{e}"));
        for needle in [
            "[emit.prologue]",
            "[emit.epilogue]",
            "@push_callee",
            "@pop_callee",
            "@frame_alloc",
            "@frame_free",
            "@move_args",
        ] {
            assert!(
                !src.contains(needle),
                "{path}: 仍写着 `{needle}`——序/尾声与收参是调用约定的事（v20 A4 起\
                 由生成器按角色 + [machine.frame] 生成），谱里只留裸指令"
            );
        }
    }
}

/// **帧内机制（riscv/arm64）的顺序**：`frame_alloc` → 存 ra/fp → 建帧指针 →
/// 存 callee-saved → 收参；尾声 = 恢复 → 恢复 ra/fp → `frame_free` → `ret`。
#[test]
fn the_store_to_frame_sequence_keeps_its_order() {
    for (name, path, alloc, free, ret) in [
        (
            "riscv64",
            "isa/riscv64.toml",
            "Inst :: Addi { dst : Reg :: X2",
            "Inst :: Addi { dst : Reg :: X2 , src : Reg :: X2 , imm : __sp_chunk",
            "Inst :: Ret",
        ),
        (
            "arm64",
            "isa/arm64.toml",
            "Inst :: Subimmx {",
            "Inst :: Addimmx { dst : Reg :: SP , src : Reg :: SP , imm : __sp_chunk",
            "Inst :: Ret",
        ),
    ] {
        let text = text_of(path);
        let start = text.rfind("fn emit_prologue").expect("emit_prologue");
        let end = text[start..]
            .find("fn emit_spill_load")
            .map(|i| start + i)
            .expect("emit_spill_load");
        let body = &text[start..end];
        let p_end = body.find("fn emit_epilogue").expect("emit_epilogue");
        let (pro, epi) = (&body[..p_end], &body[p_end..]);
        let seq = |hay: &str, needle: &str, what: &str| {
            hay.find(needle)
                .unwrap_or_else(|| panic!("{name}: {what} 里没有 `{needle}`"))
        };
        let a = seq(pro, alloc, "序言");
        // 搬运指令移入统一候选选择器；此守卫只检查阶段顺序，实际访存与
        // 恢复值由 forge-codegen 的 fixed_saves/frame_coordinates 独立解释器验证。
        let s = seq(pro, "__frame_emit", "序言");
        let r = seq(pro, "__layout_ok", "序言");
        assert!(a < s && s < r, "{name}: 序言必须是 分配 → 保存 → 收参");
        let l = seq(epi, "__frame_emit", "尾声");
        let f = seq(epi, free, "尾声");
        // `emit_epilogue` 首分支为 `omit_frame` 提前返回，正常路径的 `ret` 位于恢复与释放帧之后。
        let rt = epi
            .rfind(ret)
            .unwrap_or_else(|| panic!("{name}: 尾声里没有 `{ret}`"));
        assert!(
            l < f && f < rt,
            "{name}: 尾声必须是 恢复 → 释放帧 → 返回（实际 {l} / {f} / {rt}）"
        );
    }
}
