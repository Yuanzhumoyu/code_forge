//! 参数化变体投影的行为守卫（v19 V5）。
//!
//! 判据（计划 §5 V5，G4「一份源谱 → 多个位宽变体」）：
//!
//! 1. **默认档不受影响**：不传 `params` 时不过滤、不替换——同一份谱的指令清单
//!    与"没有变体机制"时逐项相同；
//! 2. **参数必须在 `[meta].variants` 里声明且落在声明域内**（拼错参数名 = 报错，
//!    不静默无事发生——否则用户会以为"投影生效了"）；
//! 3. `only_variants` 命中 ⇒ 声明消失，且**引用了被投影掉指令的 `[[lower.<op>]]`
//!    规则连带消失**；未命中的参数不构成排除；
//! 4. `{参数名}` 在 `asm` 与 lowering 里替换成取值（宽度是数据，不是硬编码）。
//!
//! 数字快照（`riscv64` 的 RV32 投影）变了 ⇒ 有人改了 W 族/帧件的变体标注，
//! 必须人工复核"这是有意的 xlen 依赖吗"，复核后同步更新本文件与计划 §5 的结论。

use std::path::{Path, PathBuf};

use forge_isa_dsl::report;
mod common;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// 展开一份发行谱（`params` 为空 = 默认档）。
fn insts(
    isa: &str,
    params: &[&str],
) -> (report::IsaSummary, Vec<report::InstRow>, report::Projection) {
    let path = root().join("isa").join(isa);
    let spec = report::load_spec(&path).unwrap_or_else(|d| panic!("加载 {isa} 失败：{d:?}"));
    let list: Vec<String> = params.iter().map(|s| (*s).to_string()).collect();
    let opts = report::RunOpts::with_params(&list).expect("参数形态合法");
    report::insts_projected_loaded(&spec, &opts)
        .unwrap_or_else(|d| panic!("展开 {isa}（params = {params:?}）失败：{d:?}"))
}

/// 一份谱的校验诊断（`params` 为空 = 默认档）。
fn diags(isa: &str, params: &[&str]) -> Vec<report::DiagLine> {
    let path = root().join("isa").join(isa);
    let list: Vec<String> = params.iter().map(|s| (*s).to_string()).collect();
    let opts = report::RunOpts::with_params(&list).expect("参数形态合法");
    report::validate_file_opts(&path, &opts).0
}

/// 根谱默认选择必须与显式选择相同；没有默认值的谱仍保留零投影行为。
#[test]
fn defaults_match_explicit_root_selection() {
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_str().unwrap();
        let table: toml::Table = toml::from_str(&spec.text).unwrap();
        let defaults: std::collections::BTreeMap<String, i64> = table
            .get("meta")
            .and_then(|meta| meta.get("variant_defaults"))
            .and_then(toml::Value::as_table)
            .map(|values| {
                values
                    .iter()
                    .map(|(name, value)| (name.clone(), value.as_integer().unwrap()))
                    .collect()
            })
            .unwrap_or_default();
        let (isa_sum, rows, p) = insts(isa, &[]);
        assert_eq!(p.params, defaults, "{isa} 必须使用根谱声明的默认选择");
        if defaults.is_empty() {
            assert!(p.dropped_insts.is_empty(), "{isa} 默认档不该丢指令");
            assert!(p.dropped_decls.is_empty(), "{isa} 默认档不该丢声明");
        } else {
            let arguments: Vec<_> = defaults
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
            let (_, explicit, projection) = insts(isa, &arguments);
            assert_eq!(
                rows.iter().map(|r| &r.name).collect::<Vec<_>>(),
                explicit.iter().map(|r| &r.name).collect::<Vec<_>>()
            );
            assert_eq!(p.dropped_insts, projection.dropped_insts);
            assert_eq!(p.dropped_decls, projection.dropped_decls);
            assert_eq!(p.lowering_count, projection.lowering_count);
        }
        assert_eq!(p.inst_count, rows.len(), "{isa} 报告条数须与清单一致");
        assert_eq!(
            isa_sum.instructions,
            rows.len(),
            "{isa} 摘要条数须与清单一致"
        );
    }
}

/// ② 参数声明域：未声明 / 越界都必须在**校验期**报错（不静默）。
#[test]
fn undeclared_or_out_of_domain_param_is_an_error() {
    let undeclared = diags("riscv64.toml", &["nope=1"]);
    assert!(
        undeclared
            .iter()
            .any(|d| d.code == "DSL-META" && d.msg.contains("nope") && d.msg.contains("没有声明")),
        "未声明参数必须报 DSL-META 并点名参数：{undeclared:?}"
    );
    let out_of_domain = diags("riscv64.toml", &["xlen=128"]);
    assert!(
        out_of_domain
            .iter()
            .any(|d| d.msg.contains("xlen = 128") && d.msg.contains("不在声明域")),
        "越界取值必须报错并给声明域：{out_of_domain:?}"
    );
    // 没有变体机制的谱（x86/arm64）传参同样 fail-closed。
    let none_declared = diags("x86.toml", &["xlen=32"]);
    assert!(
        none_declared
            .iter()
            .any(|d| d.msg.contains("没有声明任何变体参数")),
        "无变体谱传参必须 fail-closed：{none_declared:?}"
    );
}

/// ③ 发行谱投影账目快照：指令数读取同一份 pins；精确核对被移除的 RV64 指令。
///
/// 数字随 riscv64 谱增长而变（更新前先跑 `forge-isa insts isa/riscv64.toml --params xlen=32`
/// 看账目，人工核对后被投影掉的是不是**真的都是 RV64 专属**）：
/// 119 → **137**（2026-10-04 riscv64 补字节/半字访存 6 条、W 立即数移位 3 条、`BGEU`、
/// `FENCE_I`/`FENCE_TSO`、Zicsr 6 条），被投影掉的 RV64 专属指令 14 → **17**
/// （新补的 `SLLIW`/`SRLIW`/`SRAIW` 是 RV64 专属，`LB`/`LHU`/`CSRRW` 一类在 RV32 上都在），
/// 故 RV32 视角 105 → **122**（2026-10-04 再补 `JALR3` 与 `FENCE_PS`：两者都不标 `xlen`，
/// RV32 视角同样保留）；`lowering` 108 与逐节丢弃合计 15 不变
/// （被丢的 lowering 全是"点了被投影掉的引用名"的那 14 条）。
/// 2026-10-07（浮点 rm 批次）：139 → **173**（`fcvt` 族每条拆成"rm 操作数 + 省略 rm"两条、
/// 浮点算术 5 族各加一条显式 rm），RV64 专属从 17 → **33**——新增的 16 条是
/// `FCVT_{L,LU}_{S,D}` 与 `FCVT_{S,D}_{L,LU}` 两两成对（`.l`/`.lu` 源或目的都是 RV64 才有），
/// 故 RV32 视角 122 → **140**；`lowering` 108 → **106**（`Fptosi`/`Fptoui` 里那 2 条点
/// `FCVT_L_D`/`FCVT_LU_D` 的规则随引用名被投影掉），逐节丢弃合计 15 → **17**。
#[test]

fn riscv_rv32_projection_snapshot() {
    let (_, rows, p) = insts("riscv64.toml", &["xlen=32"]);
    assert_eq!(
        p.dropped_insts.len(),
        61,
        "仅排除 RV64 的宽整数、GPR 双精度位搬移和双字原子，RV32D 浮点必须保留"
    );
    for name in [
        "LD",
        "SD", // 64 位访存（帧/ABI 结构件的引用虽被整节丢掉，指令本身仍按 xlen 过滤）
        "FMV_D_X",
        "FMV_X_D", // D 浮点仍存在，但与64位GPR的单指令位搬移只属于RV64。
        "LWU",
        "ADDIW", // v20 V9 补的 RV64 载入/算术
        "ADDW",
        "SUBW",
        "MULW",
        "DIVW",
        "DIVUW",
        "REMW",
        "REMUW", // W 族 R 型
        "SLLW",
        "SRLW",
        "SRAW", // W 族寄存器移位
        "SLLIW",
        "SRLIW",
        "SRAIW", // W 族立即数移位（2026-10-04 补）
        "FCVT_L_S",
        "FCVT_L_S_RNE",
        "FCVT_LU_S",
        "FCVT_LU_S_RNE", // 2026-10-07 浮点 rm 批次
        "FCVT_L_D",
        "FCVT_L_D_RNE",
        "FCVT_LU_D",
        "FCVT_LU_D_RNE",
        "FCVT_S_L",
        "FCVT_S_L_RNE",
        "FCVT_S_LU",
        "FCVT_S_LU_RNE",
        "FCVT_D_L",
        "FCVT_D_L_RNE",
        "FCVT_D_LU",
        "FCVT_D_LU_RNE",
        "AMOADD_D",
        "AMOSWAP_D",
        "LR_D",
        "LR_D_AQ",
        "LR_D_RL",
        "LR_D_AQ_RL",
        "SC_D",
        "SC_D_AQ",
        "SC_D_RL",
        "SC_D_AQ_RL",
    ] {
        assert!(
            p.dropped_insts.contains(&name.to_string()),
            "投影必须丢掉 {name}：{:?}",
            p.dropped_insts
        );
        assert!(
            !rows.iter().any(|r| r.name == name),
            "投影后清单里不该有 {name}"
        );
    }
    // 104 → 105（2026-10-01）：riscv 补了 `FSGNJ_D`（`fpr_mov` 的 64 位档）。它**不标**
    // `xlen`——RV32D 同样定义 `fsgnj.d`（D 扩展在 RV32 上存在），所以 RV32 视角该留下它。
    assert_eq!(
        p.inst_count,
        pin_usize("projection.rv32.riscv64"),
        "RV32 投影指令数应与已审查快照一致"
    );
    assert_eq!(rows.len(), p.inst_count);
    // 96 → 100（2026-10-01）：riscv 补了 `Fload`/`Fstore` 各两条（单/双精度）lowering，
    // 它们的 `when` 只按宽度分派、引用的 `FLW`/`FSW` 与 `FLD`/`FSD` 在 RV32 视角下都还在。
    // 100 → 108（同日）：再补浮点算术 `Fadd`/`Fsub`/`Fmul`/`Fdiv` 各两条（单/双精度），
    // 引用的是 `FADD_S`/`FADD_D` 等 F 扩展指令，同样不随 `xlen` 投影消失。
    // 108 → 106（2026-10-07）：`Fptosi`/`Fptoui` 里点 `FCVT_L_D`/`FCVT_LU_D` 的两条规则
    // 随引用名（现在叫 `FCVT_L_D`/`FCVT_LU_D`，标了 `xlen=[64]`）被投影掉。
    // 105 → 111（2026-10-25，v27 M6-104）：riscv 补了 i1/i8/i16 的 `Load`/`Store` 规则
    // 各 2 条（`lbu`/`lhu`/`sb`/`sh` 都在 RV32 视角里），投影后照样留下。
    // 111 → 113（2026-11-01，v31）：补 `Ptrtoint`/`Inttoptr` 两条直拷规则；
    // 64 位指针转换在 RV32 投影里不消失（引用的是 `MOV_RM8_R64`/`MV`，不是被投影的指令）。
    // 2026-11-06 复核：移除错误的原子 RMW/CAS 模板，展开后默认少 8 条、RV32 少 7 条。
    // RMW 的 dispatch 会展开多个宽度；被删除的模板中有一条原先已被 RV32 投影排除。
    // FLEN 改为 64 不应删掉 RV32D 的单/双精度指令，也不代表 RV32 已能端到端执行。
    for name in [
        "FLW",
        "FSW",
        "FLD",
        "FSD",
        "FSGNJ_D",
        "FSGNJN_D",
        "FSGNJX_D",
        "FMADD_S",
        "FMADD_D",
        "FMADD_S_RM",
        "FMADD_D_RM",
        "AMOSWAP_W",
        "LR_W",
        "LR_W_AQ",
        "LR_W_RL",
        "LR_W_AQ_RL",
        "SC_W",
        "SC_W_AQ",
        "SC_W_RL",
        "SC_W_AQ_RL",
    ] {
        assert!(rows.iter().any(|r| r.name == name), "RV32D 必须保留 {name}");
    }
    // OutgoingArgAddr 用 ADDI 形成目标 SP 地址，在 RV32/RV64 中都保留。
    // 2026-11-07：扩展/截断合并后两种投影均减少四条规则。这里仍是只读清单，
    // 并未将机器寄存器容量、移位编码或 ABI 改为 RV32，不能作为执行能力证明。
    // 六条检查算术规则删除，其中三条原先会因引用 RV64 W 指令而被投影删除。
    // 位操作移入通用合法化：默认档删 7 条，RV32 档删 4 条；其余 3 条原先已被投影排除。
    // 旋转再移出两条，两种投影都不再保留独立 lowering。
    // 2026-11-08：浮点转整数删去六条默认规则，其中四条曾留在 RV32；
    // Iadd/Isub/Imul 不再用 W 变体分派，删除三条原本只在 RV64 的规则。
    // 2026-11-13 复核已有原子访存：Load/Store 各四档共八条，RV32 留下各三档。
    // 64 位档引用 LD/SD，随指令投影删除；其余六条仍带 FENCE，不授予 RV32 执行能力。
    // FMA 和窄原子规则保留；引用双字原子的规则与 LD/SD 规则一起按目标投影删除。
    // 当前完整组合还包含此前新增的十四条浮点／原子规则；两种调用各增加一条。
    // 2026-12-20 复核：当前组合实测 115 条（此前硬编码 109 未随新增规则同步）。
    assert_eq!(
        p.lowering_count, 128,
        "保留 RV32D、W 原子及两种声明调用规则"
    );
    let dropped: usize = p.dropped_decls.iter().map(|(_, n)| n).sum();
    assert_eq!(
        dropped, 26,
        "逐节丢弃 GPR spill 一项及十五条引用 RV64 专属指令的规则：{:#?}",
        p.dropped_decls
    );
    for what in ["[machine.spill.gpr]", "[[lower.<op>]]"] {
        assert!(
            p.dropped_decls.iter().any(|(w, _)| w == what),
            "必须报到 {what}：{:#?}",
            p.dropped_decls
        );
    }
    // 除法的宽/窄 dispatch 共删除八条规则，其中四条原先已被 RV32 排除。
    // 该轮默认档为 99、RV32 为 90；上述转换和算术迁移后为 90／86。
    let (_, def_rows, def_p) = insts("riscv64.toml", &[]);
    assert_eq!(def_rows.len(), pin_usize("projection.native.riscv64"));
    // 新增的符号、平方根和精度转换共十条；它们都属于 F/D，RV32D 同样保留。
    // 当前默认档与 RV32 相差四条普通／原子 LD/SD 规则。
    assert_eq!(def_p.lowering_count, 153);
}

/// ④ 级联的**边界**：未被投影的指令其 lowering 规则必须留下（不许多丢）。
#[test]
fn cascade_keeps_unrelated_lowering() {
    let (_, _, p) = insts("riscv64.toml", &["xlen=32"]);
    let (_, _, native) = insts("riscv64.toml", &[]);
    // 与同一份谱的实际默认档比较，不能沿用旧基数把已删除的规则算成投影损失。
    // 仅删除引用 RV64 专属指令的十四条规则；窄原子及 F/D 规则不能被 XLEN 误删。
    assert_eq!(
        native.lowering_count - p.lowering_count,
        25,
        "只删除依赖 RV64 专属指令的规则：{:#?}",
        p.dropped_decls
    );
}

/// ⑤ 只对**调用方传了的参数**做排除：传 `xlen=64` 时原生指令集完整保留。
#[test]
fn only_supplied_params_gate() {
    let (_, rows, p) = insts("riscv64.toml", &["xlen=64"]);
    assert_eq!(
        rows.len(),
        pin_usize("projection.native.riscv64"),
        "xlen=64 是原生视角，一条都不该丢"
    );
    assert!(p.dropped_insts.is_empty());
    assert_eq!(p.lowering_count, 153);
}

/// ⑥ `{参数名}` 替换：`asm` 与 `[[lower.<op>]].insts` 里的 `{参数名}` 换成本次取值。
///
/// 用一个**最小合成谱**验证替换语义本身（发行谱的 `asm` 目前不含参数占位符）。
#[test]
fn param_substitution_in_asm_and_lowering() {
    let src = r#"
[meta]
name = "vtoy"
variants = { width = [16, 32] }
endian = "little"
mode = 16

[encoding]
kind = "fixed"
bits = 16

[reg.gpr8]
names = ["R0", "R1", "R2", "R3"]

[operand.g]
kind = "reg"
class = "gpr8"

[form.RR]
fields = [
  "opcode[15:12]",
  "rd[10:8]",
  "rs1[7:5]",
]

[inst.ADD]
form = "RR"
opcode = 1
asm = "add{width} {dst:g:out}, {src:g}"
effect = ["Pure"]

[[lower.Iadd]]
insts = ["ADD {out}, {0}"]
"#;
    // 默认档：参数占位符**不许留下**（生成的汇编会打印出字面 `{width}`）——
    // 报出可操作的错误，点名这是变体参数与怎么传值。
    let err = report::insts_projected_opts(src, &report::RunOpts::default())
        .expect_err("默认档的 asm 留着参数占位符必须报错");
    let msg = err
        .iter()
        .map(|d| d.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        msg.contains("变体参数") && msg.contains("width") && msg.contains("--params"),
        "默认档的报错必须点名参数与传法：{msg}"
    );
    // 传了 `width=32` ⇒ 文本被替换成取值（宽度是数据，不是硬编码）。
    // 报告里的 `asm` 是**规范化后**的形态（命名是作者面语法，下游只见 `{序号}`）。
    let opts = report::RunOpts::with_params(&["width=32".to_string()]).expect("形态合法");
    let (_, rows32, p32) = report::insts_projected_opts(src, &opts).expect("投影合法");
    assert_eq!(rows32[0].asm, "add32 {0}, {1}");
    assert_eq!(p32.params.get("width"), Some(&32));
    assert!(
        p32.dropped_insts.is_empty(),
        "没标 only_variants ⇒ 一条都不丢"
    );
}

/// ⑦ `only_variants` 的声明一致性：未声明的参数名 / 越界取值都必须在**校验期**报错。
///
/// 不做这条的后果：标了 `only_variants` 却永远不生效（参数根本没声明 ⇒ 永远不会传进来），
/// 作者会以为"变体机制没起作用"而查错方向。
#[test]
fn gate_must_reference_declared_params() {
    let base = |gate: &str, meta_variants: &str| {
        format!(
            r#"
[meta]
name = "vtoy"
{meta_variants}
endian = "little"
mode = 16

[encoding]
kind = "fixed"
bits = 16

[reg.gpr8]
names = ["R0", "R1"]

[operand.g]
kind = "reg"
class = "gpr8"

[form.RR]
fields = [
  "opcode[15:12]",
  "rd[10:8]",
]

[inst.ADD]
form = "RR"
opcode = 1
asm = "add {{dst:g:out}}"
effect = ["Pure"]
{gate}
"#
        )
    };
    let err_of = |src: &str| {
        report::validate_opts(src, &report::RunOpts::default())
            .iter()
            .map(|d| format!("{}: {}", d.code, d.msg))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // 未声明的参数名。
    let e = err_of(&base("only_variants = { nope = [64] }", ""));
    assert!(
        e.contains("DSL-META") && e.contains("nope") && e.contains("未声明"),
        "未声明参数必须报错：{e}"
    );
    // 取值超出声明域。
    let e = err_of(&base(
        "only_variants = { xlen = [128] }",
        "variants = { xlen = [32, 64] }",
    ));
    assert!(
        e.contains("128") && e.contains("不在声明域"),
        "越界取值必须报错：{e}"
    );
    // 合法的标记：默认档零诊断（`only_variants` 只在不传参数时"不排除"）。
    let ok = base(
        "only_variants = { xlen = [64] }",
        "variants = { xlen = [32, 64] }",
    );
    assert!(
        report::validate_opts(&ok, &report::RunOpts::default()).is_empty(),
        "合法标记不该有诊断"
    );
    // `[meta].variants` 自身：空取值域 = 任何取值都不合法，声明处就要拒。
    let e = err_of(&base("", "variants = { xlen = [] }"));
    assert!(e.contains("取值域为空"), "空取值域必须报错：{e}");
}

/// 钉死值**快照**（B2）：与 forge-codegen 守卫、lint 清点共用 `asm/ratchet/pins.txt`。
///
/// 该文件是**值**的单一事实源；此处只重复 8 行读取（测试二进制之间不能直接共享代码，
/// 除非另开 `tests/common` 模块——后续可合并，值本身不会分叉）。
fn pin_usize(key: &str) -> usize {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/tools/forge-tests/asm/ratchet/pins.txt");
    std::fs::read_to_string(p)
        .expect("asm/ratchet/pins.txt")
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{key} = ")))
        .unwrap_or_else(|| panic!("快照缺少 {key}"))
        .trim()
        .parse()
        .expect("快照值应为整数")
}
