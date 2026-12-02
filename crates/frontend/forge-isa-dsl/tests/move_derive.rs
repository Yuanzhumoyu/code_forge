//! **搬运族派生**（v20 V8）：ISA 只写"这条指令搬多少位"（`data_width`），方向 / 寄存器族 /
//! 立即数还是内存**全部由操作数结构派生**。
//!
//! 这是 `gpr_mov`/`fpr_mov`/`vec_mov`/`gpr_mov_imm`/`fpr_to_gpr_mov`/`gpr_to_fpr_mov`/
//! `wide_vec_load`/`wide_vec_store` 八个手写角色的替代品——它们要么把**可派生**的事实
//! （方向、类别、立即数）手抄一遍，要么把**宽度**编进角色名，两者都会让"另一种寄存器组/
//! 另一种位宽的 ISA"接不进来。
//!
//! 本文件钉住四件事：
//!
//! 1. **位宽是谱的数据**——把 x86 的 `data_width` 从 32/64 改成 16/128，生成物跟着走，
//!    写死的 32/64 分派臂一个不留（回潮成 `if size == 4 { MOVSS } else { MOVSD }` 即变红）；
//! 2. **三操作数搬移的第三槽自动填成源**（riscv `fsgnj.s rd, rs, rs` 就是寄存器搬移）；
//! 3. **缺搬运 ⇒ 生成物里 fail-closed**（类间位搬移方向尤其危险：拿同类搬移顶上会把
//!    FPR 的号当 GPR 号用 = 静默错值）；
//! 4. 同宽纯搬运保留全部编码候选，实际操作数与请求决定可用项；
//!    `data_width` 写在非纯搬运指令上仍在生成期报错。
//!
//! 端到端那一半（真编出 `fmv.d.x`/`fmv.x.d`）在
//! `crates/backend/forge-codegen/tests/bank_mov.rs`（合成约定"浮点进 int 池"）。

use std::path::Path;

use forge_isa_dsl::{expand_str, read_isa_file};

#[test]
fn equal_width_specializations_preserve_alternative_encodings() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../backend/forge-codegen/tests/isa/move_features16.toml");
    let source = forge_isa_dsl::loader::LoadedSpec::load(&path).unwrap().text;
    // 基线与扩展条件可以共享形状、宽度，后端生成不能提前固定某一条。
    expand_str(&source, "moves", &path).unwrap();
    let duplicate = format!(
        "{source}\n[inst.DUPLICATE]\ndata_width = 16\nform = 'RR'\nopcode = 0x63\n\
         requires = ['move.state', 'move.fast']\n\
         asm = 'duplicate {{out:a16:out}}, {{input:a16}}'\n"
    );
    // 同宽同扩展的纯搬运可以是不同编码；不以类别摘要拒绝其声明。
    let generated = expand_str(&duplicate, "moves", &path).unwrap().to_string();
    assert!(generated.contains("ExtMove") && generated.contains("Duplicate"));
}

fn flat_file(path: &str, mod_name: &str) -> (String, String) {
    let src = spec_source(path);
    let t: String = expand_str(&src, mod_name, Path::new(path))
        .unwrap_or_else(|e| panic!("展开 {path} 失败：{e}"))
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    (src, t)
}

fn spec_source(path: &str) -> String {
    let (_, resolved) = read_isa_file(path).unwrap_or_else(|e| panic!("读 {path} 失败：{e}"));
    forge_isa_dsl::loader::LoadedSpec::load(&resolved)
        .expect("加载完整谱")
        .text
}

fn flat_mut(src: &str, mod_name: &str, path: &str) -> Result<String, String> {
    Ok(expand_str(src, mod_name, Path::new(path))?
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect())
}

/// 只检查集中构造器，避免把编码器中的指令变体误算成可用搬运能力。
fn register_constructor(t: &str) -> &str {
    t.split_once("fnmake_reg_move(")
        .expect("搬运构造器")
        .1
        .split_once("fnoperands(")
        .expect("构造器之后的操作数接口")
        .0
}

/// 删掉 `anchor` **之后**最近的一整行 `data_width = …`（谱文件是 CRLF，按行尾切）。
fn strip_data_width_after(src: &str, anchor: &str) -> String {
    let at = src
        .find(anchor)
        .unwrap_or_else(|| panic!("谱里应有 {anchor}"));
    let k = src[at..]
        .find("data_width = ")
        .map(|i| at + i)
        .expect("该处应有 data_width");
    let end = src[k..].find('\n').map(|i| k + i + 1).unwrap_or(src.len());
    format!("{}{}", &src[..k], &src[end..])
}

/// 删掉**模板行**里的 `, data_width = …`（行内键，删到该行的 `}` 之前）。
fn strip_row_data_width(src: &str, inst: &str) -> String {
    let anchor = format!("inst = \"{inst}\"");
    let at = src
        .find(&anchor)
        .unwrap_or_else(|| panic!("谱里应有模板行 {inst}"));
    let k = src[at..]
        .find("data_width = ")
        .map(|i| at + i)
        .expect("该行应有 data_width");
    let start = src[..k].rfind(',').unwrap_or(k);
    let end = src[k..].find('}').map(|i| k + i).expect("行尾应有 `}`");
    format!("{}{}", &src[..start], &src[end..])
}

/// ① **位宽是谱的数据**：把 x86 的**所有** `data_width` 往上搬一档
/// （32→64、64→128、128→256、256→512、512→1024），生成器必须跟着走。
///
/// 覆盖四处生成点——降低侧的返回/实参/取值、收参侧（`move_args`）、类间位搬移、宽向量
/// 拷贝——所以断言是"生成物里出现的分派档位**恰好**等于谱里声明的那些"。
#[test]
fn x86_move_widths_follow_the_spec() {
    let (src, _) = read_isa_file("isa/x86.toml").expect("读 x86 谱");
    // 从大到小替换（否则 64→128 之后又被 128→256 二次替换）。
    let mut mutated = src.clone();
    for (from, to) in [
        (512u32, 1024u32),
        (256, 512),
        (128, 256),
        (64, 128),
        (32, 64),
    ] {
        mutated = mutated.replace(
            &format!("data_width = {from}"),
            &format!("data_width = {to}"),
        );
    }
    // 谱里声明了哪些档（改完全都往上搬了一档）。
    let declared: std::collections::BTreeSet<u32> = mutated
        .match_indices("data_width = ")
        .map(|(at, _)| {
            let rest = &mutated[at + "data_width = ".len()..];
            rest.split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse::<u32>()
                .unwrap()
        })
        .collect();
    assert!(
        declared.contains(&128) && declared.contains(&1024) && !declared.contains(&32),
        "变异没生效：{declared:?}"
    );
    let t = flat_mut(&mutated, "x86", "isa/x86.toml").expect("改了位宽也该照样展开");

    // 生成物里每一处**搬运分派臂**的档位都必须是谱里声明过的宽度（多一个 = 写死了）。
    // 只看紧跟着搬运指令构造的那些比较（别的生成代码里也有 `<= N u32`，与此无关）。
    for op in ["<=", "=="] {
        let mut at = 0usize;
        while let Some(i) = t[at..].find(op) {
            let abs = at + i; // ← `i` 是相对 `at` 的偏移（上面用 `t[at..]` 找的）
            let k = abs + op.len();
            let digits: String = t[k..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && t[k + digits.len()..].starts_with("u32") {
                let end = k + digits.len() + 3;
                let nxt: String = t[end..].chars().take(260).collect();
                if ["Inst::Mov", "Inst::Vmov", "Inst::Fmv", "Inst::Fsgnj"]
                    .iter()
                    .any(|v| nxt.contains(v))
                {
                    let w: u32 = digits.parse().unwrap();
                    assert!(
                        declared.contains(&w),
                        "搬运分派臂用了谱里没声明的 {w} 位（写死了？）——声明：{declared:?}"
                    );
                }
            }
            at = k;
        }
    }
    // 通用内存搬运仍按声明的精确宽度生成；间接 ABI 不再另建内存搬运分支。
    for w in [512u32, 1024] {
        assert!(
            t.contains(&format!("=={w}u32")),
            "谱里声明的 {w} 位档没进生成物（内存族按精确宽度分派）"
        );
    }
    // 集中构造器包含拓扑与编码检查，按候选边界取完整分支，不依赖固定文本窗口。
    let constructor = register_constructor(&t);
    let candidates: Vec<_> = constructor.split("ifwidth<=").skip(1).collect();
    assert!(!candidates.is_empty());
    for candidate in &candidates {
        let (bits, _) = candidate.split_once("u16").expect("搬运容量");
        assert!(declared.contains(&bits.parse::<u32>().unwrap()), "{bits}");
    }
    for (bits, vn) in [(64u32, "Movss"), (128u32, "Movsd")] {
        let hit = candidates.iter().any(|arm| {
            arm.starts_with(&format!("{bits}u16")) && arm.contains(&format!("Inst::{vn}{{"))
        });
        assert!(hit, "应有 {bits} 位的分派臂指向 `{vn}`");
    }
    // 类间位搬移和普通向量访存的指令定义仍完整保留。
    for vn in ["MovqXmmR64", "MovqR64Xmm", "VmovupsZmmMem"] {
        assert!(t.contains(vn), "搬运族指令 `{vn}` 应参与生成");
    }
    // ABI 路径调用集中构造器，不能各自复制一个默认物理槽。
    assert!(
        t.matches("::make_reg_move(").count() >= 2,
        "降低侧与收参侧应共用能力接口"
    );
}

/// ② 三操作数搬移：**第三槽自动填成源**（riscv `fsgnj.s rd, rs, rs` 就是寄存器搬移）。
///
/// 这条同时钉住 riscv 谱里"双精度档真的申报了 `data_width`"——缺了它 `f64` 的参数/返回
/// 全编不出来（v20 V6 修的那个洞）。
#[test]
fn riscv_three_operand_move_fills_the_third_slot() {
    let (_src, t) = flat_file("isa/riscv64.toml", "riscv64");
    let constructor = register_constructor(&t);
    // 两个源字段各自挑选合法别名，但必须来自同一个物理资源。
    let candidate = constructor
        .split("ifwidth<=")
        .find(|arm| arm.contains("Inst::FsgnjD{"))
        .expect("双精度搬运候选");
    assert!(
        candidate.contains("for__move_field_1in__machine_views(source,")
            && candidate.contains("for__move_field_2in__machine_views(source,")
            && candidate.contains("src:__move_field_1,src2:__move_field_2"),
        "两个输入字段应绑定同一个源的合法视图"
    );
    // 第三槽（Reg 字段序号 2）也要映射进指令包，否则 regalloc 不知道它读的是同一个 vreg。
    assert!(
        t.contains("foropin&operands{") && t.contains("map_reg_field(value,index,op.field,is_def)"),
        "第三个寄存器的映射不能漏（否则第三槽读不到源）"
    );
}

/// ③ 把类间位搬移的 `data_width` 删掉 ⇒ 生成物里两条跨类路径都变成明确的 fail-closed。
///
/// riscv 的 `fmv.x.d`/`fmv.d.x` 正是"整数值寄存器 ↔ 浮点寄存器"的按位搬移；缺它时拿同类
/// 搬移顶上会把 FPR 的号当 GPR 号用（`Reg::from_index(10, GPR)` = `x10`）——静默错值。
#[test]
fn stripping_the_data_width_makes_the_cross_bank_path_fail_closed() {
    let src = spec_source("isa/riscv64.toml");
    // 只删**类间搬移**那两条的 `data_width`（FSGNJ 的寄存器搬移留着，
    // 否则连"浮点进浮点"也没了，测不到跨类那一支）。
    let mut mutated = src.clone();
    for inst in ["FMV_W_X", "FMV_D_X"] {
        mutated = strip_data_width_after(&mutated, &format!("[inst.{inst}]"));
    }
    for inst in ["FMV_X_W", "FMV_X_D"] {
        mutated = strip_row_data_width(&mutated, inst);
    }
    assert!(
        !mutated.contains("data_width = 32") || mutated.contains("FSGNJ_S"),
        "变异没生效"
    );
    assert!(
        mutated.contains("FSGNJ_S") && mutated.contains("data_width = 32"),
        "FSGNJ（同类搬移）应保留，否则测不到跨类那一支"
    );
    let t = flat_mut(&mutated, "riscv64", "isa/riscv64.toml")
        .expect("删掉 data_width 后仍应能展开（只是 fail-closed）");
    let constructor = register_constructor(&t);
    assert!(
        constructor.contains("noencodableregistermove:"),
        "缺搬运时必须返回明确错误"
    );
    assert!(constructor.contains("Inst::FsgnjD{"));
    for variant in ["FmvXW", "FmvXD", "FmvWX", "FmvDX"] {
        assert!(
            !constructor.contains(&format!("Inst::{variant}{{")),
            "删掉声明后，{variant} 不能继续作为搬运候选"
        );
    }
    // 指令变体本身还在（只删了 `data_width`，没删指令），但它们不再被发射引用。
    assert!(
        t.contains("FmvXD") && t.contains("FmvDX"),
        "指令变体应仍存在（谱里没删指令）"
    );
    // 指令编码能力与语义搬运能力分别检查，避免仅靠错误文本得到假阳性。
}

/// ④ 同宽候选不能按文件类别合并；实际编码视图和接受域由选择入口验证。
#[test]
fn two_candidates_of_the_same_width_remain_available() {
    let (src, _) = read_isa_file("isa/x86.toml").expect("读 x86 谱");
    // 只改 MOVD_FREG_IREG 那一处（按指令名定位，避免误伤别的 32 位档）：
    // 只检查声明保留，不宣称篡改后的语义宽度符合真实 x86 指令。
    let mutated = strip_data_width_after(&src, "[inst.MOVD_FREG_IREG]");
    let mutated = mutated.replacen(
        "[inst.MOVD_FREG_IREG]",
        "[inst.MOVD_FREG_IREG]\ndata_width = 64",
        1,
    );
    assert!(
        mutated.contains("[inst.MOVD_FREG_IREG]\ndata_width = 64"),
        "变异没生效"
    );
    let generated = flat_mut(&mutated, "x86", "isa/x86.toml").unwrap();
    let constructor = register_constructor(&generated);
    assert!(constructor.contains("Inst::MovdFregIreg{"));
    assert!(constructor.contains("Inst::MovqXmmR64{"));
}

/// ⑤ `data_width` 写在**非纯搬运**指令上 ⇒ 报错（不能静默不生效）。
///
/// x86 `CMPXCHG_MEM_R` 有两个 Reg 输入槽、**没有目的槽**——它不是搬运。
#[test]
fn data_width_on_a_non_mover_shape_is_rejected() {
    let (src, _) = read_isa_file("isa/x86.toml").expect("读 x86 谱");
    let mutated = src.replacen(
        "[inst.CMPXCHG_MEM_R]",
        "[inst.CMPXCHG_MEM_R]\ndata_width = 64",
        1,
    );
    assert!(
        mutated.contains("[inst.CMPXCHG_MEM_R]\ndata_width = 64"),
        "变异没生效"
    );
    let err =
        flat_mut(&mutated, "x86", "isa/x86.toml").expect_err("非搬运形状上的 data_width 必须报错");
    assert!(
        err.contains("纯搬运") || err.contains("目的槽"),
        "错误应说明形状要求：{err}"
    );
}

/// ⑥ **发行谱里不再有任何搬运角色**（反回潮）：八个手写角色一个都不许回来。
///
/// 它们各自对应一条可派生或可申报的事实——回到手写角色就是回到"为某个 ISA 开洞"。
#[test]
fn shipped_specs_declare_no_move_roles() {
    const GONE: [&str; 8] = [
        "gpr_mov",
        "gpr_mov_imm",
        "fpr_mov",
        "vec_mov",
        "fpr_to_gpr_mov",
        "gpr_to_fpr_mov",
        "wide_vec_load",
        "wide_vec_store",
    ];
    for path in ["isa/x86.toml", "isa/riscv64.toml", "isa/arm64.toml"] {
        let (src, _) = read_isa_file(path).unwrap_or_else(|e| panic!("读 {path} 失败：{e}"));
        for name in GONE {
            assert!(
                !src.contains(&format!("roles = [\"{name}\"]")),
                "{path} 不该再有 `roles = [\"{name}\"]`（改用指令的 `data_width`）"
            );
            assert!(
                !src.contains(&format!("role = \"{name}\"")),
                "{path} 不该再有 `role = \"{name}\"`（改用指令的 `data_width`）"
            );
        }
    }
}
