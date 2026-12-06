//! lint 快照守卫（v19 V4a/V4b/V4c）：三份**发行谱**必须零结论（默认档）。
//!
//! "零误报"是 V4 的硬判据（计划 §5）：这份快照把当时的结论集固定在 **0**——任何新规则一旦
//! 在真实谱上冒结论，这个测试立刻红，逼作者先人工核对是"真阳性"还是"误报"。
//!
//! 真阳性出现时的正确动作是**修谱**：V4a 落地时 x86 就报出一个没人引用的 `gpr256` 槽
//! （`LINT-UNUSED-SLOT`），核对后删掉了它（删死槽不改变任何指令行为——`cargo test -p
//! forge-codegen --lib` 仍是 1150 passed）。**不要**把快照改成非零来"修"测试。
//!
//! V4c 追加三条规则，各自带自己的判据：
//!
//! - `LINT-BITFIELD-OVERLAP`（默认档）：arm64 首次就报 4 条 `idx3`×`op8`（STP/LDP 的 X/W
//!   四条）——核实为**真阳性**（`idx3` 的 bit24 与 `op8` 常量重复写同一位；两者取值恰好一致
//!   所以黄金字节没暴露它）⇒ 已修谱：`idx3`(offset 22,width 3) → `idx2`(offset 22,width 2)，
//!   值 4/5 → 0/1（`op8` 常量给 bit24=1）。修后 `cargo test -p forge-codegen --lib` 仍
//!   **1264 passed**（89 条 arm64 向量逐字节不变）。
//! - `LINT-OP-GAP`（需 `--ops`）：口径必须与计划 §10.3 逐数字一致（见下）。
//! - `LINT-REF-UNUSED`（**opt-in** `--refs`）：预留引用名是合法写法，只钉数字不做门槛。

use std::path::{Path, PathBuf};

use forge_isa_dsl::lint::{
    LintOpts, OpsCoverage, host_ops_from_toml, lint_source, lint_source_opts,
};
use forge_isa_dsl::report;
mod common;
#[path = "common/pins.rs"]
mod pins;
use pins::read_pins;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn shipped_specs_are_lint_clean() {
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_string_lossy();
        let found = lint_source(&spec.text).unwrap_or_else(|d| panic!("{isa} 校验不过：{d:?}"));
        assert!(
            found.is_empty(),
            "{isa} 不该有 lint 结论（真阳性请修谱，别改快照）：{found:?}"
        );
    }
}

/// 守卫本身有效：追加一个没人引用的槽 ⇒ 必须报 `LINT-UNUSED-SLOT`。
#[test]
fn the_guard_can_fail() {
    let path = root().join("isa/arm64.toml");
    let spec = report::load_spec(&path).expect("加载 arm64");
    let mutated = format!(
        "{}\n[operand.dead_slot]\nkind = \"imm\"\nbits = 4\n",
        spec.text
    );
    let found = lint_source(&mutated).expect("变异谱仍合法");
    assert!(
        found
            .iter()
            .any(|d| d.code == "LINT-UNUSED-SLOT" && d.msg.contains("dead_slot")),
        "变异后必须报出来：{found:?}"
    );
}

/// V4c 的能力缺口口径必须与方案 §10.3 逐数字一致（这是"三类分开报"的判据）。
///
/// 真缺口变了（补了 lowering / 宿主加了 op）⇒ 必须人工复核后同步本快照与 §10.3。
#[test]
fn op_gap_matches_section_10_3() {
    let host_ops = host_ops();
    // (ISA, 覆盖, 终结, 宿主管线, 真缺口数)
    // 五种位操作迁到通用合法化：x86 移出 5 项；ARM64/RV64 额外补齐 4/1 项能力。
    // 2026-11-12：RV64 四档精确 AtomicLoad／AtomicStore 已实测，覆盖 +2、真缺口 -2。
    // 2026-11-07 补齐 OutgoingArgAddr 的快照：三谱均已有 lowering，覆盖各 +1，缺口不变。
    // AsmResult 由管线捕获汇编出口，新增 op 归入宿主管线；三谱真缺口保持不变。
    // 2026-11-08：六种数值转换归入宿主管线，不能把删除 ISA 重复规则误报为能力倒退；
    // 两个饱和 op 是新增加的宿主入口。RV64 也因此具备整数转浮点的通用展开。
    // 宿主管线 7 → 8（2026-10-01）：`VaStart` 由**管线**展开成显式 IR（谱里没有 `[[lower.<op>]]`），
    // 归入 `HOST_PIPELINE_OPS`；覆盖数与三谱的真缺口数因此不变。
    // riscv 覆盖 61 → 63（2026-10-01）：补了 `Fload`/`Fstore` 的 lowering——变参的**浮点支**要在
    // riscv 上真跑，`va_arg(f64)` 展开出的 `Fload` 必须能降级（真缺口 42 → 40）。
    // riscv 覆盖 63 → 67 / 真缺口 40 → 36（2026-10-01）：补了浮点算术
    // `Fadd`/`Fsub`/`Fmul`/`Fdiv`（单/双精度各一条；此前这些 op 全是真缺口，
    // 矩阵里所有浮点算术用例因此整条 Skip）。
    // arm64 覆盖 8 → 13 / 真缺口 95 → 90（2026-10-24，v27 M6-98）：补了
    // `StackAddr`/`Load`/`Store`/`Inttoptr`/`Ptrtoint`（rustc→aarch64 首光所需）。
    // arm64 覆盖 13 → 18 / 真缺口 90 → 85（2026-10-24，v27 M6-99）：补了
    // `Icmp`/`Select`/`Sextend`/`Uextend`/`Ireduce`（aapcs64 变参展开所需）。
    // arm64 覆盖 18 → 25 / 真缺口 85 → 78（2026-10-25，v27 M6-100）：补了
    // `Ishl`/`Ushr`/`Sshr`/`Sdiv`/`Udiv`/`Srem`/`Urem`。
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_string_lossy();
        // 值在 `asm/ratchet/pins.txt`（B2 快照）：`lint.op_gap.<isa> = 覆盖,终结,宿主管线,真缺口`
        let want: (usize, usize, usize, usize) = {
            let raw = read_pins()
                .get(&format!("lint.op_gap.{isa}"))
                .unwrap_or_else(|| panic!("快照缺少 lint.op_gap.{isa}"))
                .clone();
            let v: Vec<usize> = raw
                .split(',')
                .map(|x| x.trim().parse().expect("lint.op_gap.* 应为 4 个整数"))
                .collect();
            assert_eq!(v.len(), 4, "lint.op_gap.{isa} 应为 4 个整数");
            (v[0], v[1], v[2], v[3])
        };
        let cov = coverage_source(&spec.text, &host_ops);
        assert_eq!(
            (
                cov.covered,
                cov.terminators,
                cov.host_pipeline,
                cov.gaps.len()
            ),
            want,
            "{isa} 的能力缺口口径与 §10.3 不一致（补了 lowering？宿主加了 op？）：{cov:?}"
        );
    }
    // x86 的三条真缺口点名（宿主与谱都没有）——其余两类不算缺口。
    let x86 = coverage("x86.toml", &host_ops);
    assert_eq!(
        x86.gaps,
        vec!["AddrSpaceCast", "Resume", "VaArg"],
        "{x86:?}"
    );
}

/// V4c 的"未引用 `ref`"清单（**opt-in 档**）：预留名字是合法写法，因此只钉数字。
///
/// arm64 的 27 条是该谱"还没写的整数 lowering"预留的多态名（arm64 只有 8 条 lowering）；
/// x86 的 1 条（`vmovups`）疑似残留。数字变了 ⇒ 人工复核是"补了引用"还是"新残留"。

#[test]
fn unreferenced_ref_inventory() {
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_string_lossy();
        // 值在 `asm/ratchet/pins.txt`（B2 快照）。**键名带用途前缀**：`lint.refs.*` 与
        // `lint.unassigned_bits.*` 都指向 `arm64.toml`，本会话就因两者同名把 27/262 改反过。
        let want: usize = read_pins()
            .get(&format!("lint.refs.{isa}"))
            .unwrap_or_else(|| panic!("快照缺少 lint.refs.{isa}（见 asm/ratchet/pins.txt）"))
            .parse()
            .expect("lint.refs.* 应为整数");
        let opts = LintOpts {
            check_unused_refs: true,
            ..Default::default()
        };
        let report = lint_source_opts(&spec.text, &opts).expect("谱合法");
        let n = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-REF-UNUSED")
            .count();
        assert_eq!(
            n, want,
            "{isa} 的未引用 ref 条数变了：{:?}",
            report.findings
        );
        // 默认档必须仍然零结论（预留 ref 不进默认档）。
        let plain = lint_source(&spec.text).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-REF-UNUSED"),
            "{isa} 默认档不该报未引用 ref"
        );
    }
}

/// 守卫本身有效（重叠规则）：给 arm64 加一条"两个字段抢同一批位"的指令 ⇒ 必须报。
#[test]
fn overlap_guard_can_fail() {
    let path = root().join("isa/arm64.toml");
    let spec = report::load_spec(&path).expect("加载 arm64");
    let injected = "[inst.OVERLAPTOY]\nform = \"PAIR\"\nopcode = 0xA9\nmatch = { idx2 = 0, opc2 = 0 }\nasm = \"stp {t1:r64#0}, {t2:r64#2}, [{base:r64#1}, #{imm:imm7x#3}]\"\n\n";
    // v21 W10：指令表头即名字 ⇒ 注入点与注入块都写成 `[inst.<名>]`。
    let mutated = spec
        .text
        .replace("[inst.STPX]", &format!("{injected}[inst.STPX]"));
    assert!(mutated.contains("OVERLAPTOY"), "注入点没找到");
    let found = lint_source(&mutated).expect("变异谱仍合法");
    assert!(
        found
            .iter()
            .any(|d| d.code == "LINT-BITFIELD-OVERLAP" && d.msg.contains("OVERLAPTOY")),
        "变异后必须报重叠：{found:?}"
    );
}

/// V4d 的"未指定位"清单（**opt-in** `--bits`）：只对定宽 ISA 判。
///
/// 实测（2026-09-24）与人工核对结论：
///
/// - **x86 0 条**：`prefix_scan` 变长 ISA，前缀/REX/ModRM/VEX 由编码器发射、不在位域表里
///   建模——按表判必成误报，所以这条规则整个跳过它；
/// - **riscv64 7 条**：`NOP`/`ECALL`/`EBREAK`（2026-10-04 起 + `FENCE`/`FENCE_PS`/`FENCE_I`/`FENCE_TSO`
///   4 条——fence 族改成字段形后，rd/rs1/funct3/fm 是真正的固定 0 段）——系统指令的"固定位型"（高位恒 0），
///   故意只声明 `opcode` 而不逐位声明 0（语义上它们是固定字，不是带保留位的指令字）；
///   AMO/LR/SC 的 `aq`/`rl` 原本也在这张清单里（8 条），**已修谱**：显式声明两个位域
///   （RV64A 的 acquire/release）并在四条模板体里写 0——逐字节不变（`cargo test -p
///   forge-codegen --lib` 1265 passed）；
/// - **arm64 123 条**（v20 A5 补 FP 搬运后 67 → 71：`FMOV` 的保留位段 + `LDUR/STUR` FP 族的固定 0 段；
///   2026-10-04 补逻辑（移位寄存器）族后 71 → **123**，+52 条全部是新指令的**固定 0 位**：
///   X 形式无 N 位的 16 条（`and`/`ands`/`orr`/`eor` × 4 移位）只差 `[21,22)`（N=0，N=1 的
///   `bic`/`bics`/`orn`/`eon` 另声明了 `nbit`），W 形式 32 条多出 `[15,16)`（A64 的
///   "32 位形式 imm6<32" 那条约束位，故 W 用 5 位槽 `imm5`），另有 `ands`/`bics` 无后缀形态 4 条；
///   2026-10-04 补 `tbz`/`tbnz` 后 123 → **125**：X 形式（`TBZX`/`TBNZX`）的 `b5`[31] 是
///   位序号的一部分（多字段落点，已进位域视图），W 形式（`TBZW`/`TBNZW`）的 bit31
///   才是**真正的保留位**（32 位形式的位序号只有 5 位，bit31 必须为 0）——各 +1；
///   2026-10-04 收尾三条写法后 125 → **128**（`RETR` 的 [0,5)+[10,16)、`B_AL`/`B_NV` 的 bit4
///   ——B.cond 的固定 0 位）。
///   全是保留位（A64 里 `BR`/`RET`/`B.cond`/`LDUR` 一类的固定 0 段），
///   抽查 `[4,5)`（B.cond 的固定 0 位）、`[0,5)`+`[10,16)`（BR/BLR/RET）、`[10,12)`+`[21,24)`
///   （LDUR 族）都对得上参考编码——**不是谱的缺陷**，因此保持 opt-in 的评审清单。
///   2026-10-07（aarch64 前后索引批次）：128 → **120**——新加的 8 条前后索引形态与已有的
///   8 条 LDUR/STUR 系（GPR 4 + FP 4）都把 `mode`（[11:10]，unscaled = 00）与保留位
///   `zero21`（[21]）**显式声明**了（编码器本来就发 0 ⇒ 字节不变），这 16 条的未指定位
///   因此从清单里消失。
///   2026-10-07（aarch64 寄存器偏移批次）：120 → **128**——新加的 8 条 `ADD/SUB(S) …, lsl #N`
///   与**既有逻辑族同指纹**（`[21,22)` = 移位寄存器族的 N 位恒 0、W 形式还有 `[15,16)` =
///   imm6 的最高位恒 0），这几条按现状靠"缺省 0 发射"⇒ 清单 +8。要清掉得连整个移位寄存器族
///   一起显式声明（另有其批），不是本轮的缺陷。
///   2026-10-07（aarch64 扩展寄存器批次）：128 → **176**——新加的 48 条扩展寄存器指令各带
///   `[22,24)`（`sf op S 01011 00 1 …` 里那个常量 `00` 段），与既有 `ADDREG` 一族**同指纹**，
///   同样按缺省 0 发射 ⇒ 清单 +48。这是"未指定位清单"的正常增长（保留位/固定位型），
///   不是漏字段；真要清掉得连移位/扩展两族一起显式声明。
#[test]
fn unassigned_bits_inventory() {
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_string_lossy();
        // 值在 `asm/ratchet/pins.txt`（B2 快照）：键名带用途前缀，别和 `lint.refs.*` 混。
        let want: usize = read_pins()
            .get(&format!("lint.unassigned_bits.{isa}"))
            .unwrap_or_else(|| panic!("快照缺少 lint.unassigned_bits.{isa}"))
            .parse()
            .expect("lint.unassigned_bits.* 应为整数");
        let opts = LintOpts {
            check_unassigned_bits: true,
            ..Default::default()
        };
        let report = lint_source_opts(&spec.text, &opts).expect("谱合法");
        let n = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-UNASSIGNED-BITS")
            .count();
        assert_eq!(n, want, "{isa} 的未指定位条数变了：{:?}", report.findings);
        // 默认档必须仍然零结论。
        let plain = lint_source(&spec.text).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-UNASSIGNED-BITS"),
            "{isa} 默认档不该报未指定位"
        );
    }
}

/// V4d 的"可合并为 `vary` 的族"清单（**opt-in** `--suggest`，只建议、不当门槛）。
///
/// 数字变了 ⇒ 有人合并/拆分了 lowering 族（好事就同步本快照），或新增了同形状的规则。
/// riscv 22 → 24（2026-10-01）：补 `Fload`/`Fstore` 的 lowering（单/双精度两条同形状，
/// 与既有 `Load`/`Store` 一样是"建议合并"的候选，不强行 `vary`——宽窄两条写法更直观）。
/// riscv 24 → 28（2026-10-01）：同上，浮点算术 `Fadd`/`Fsub`/`Fmul`/`Fdiv` 各多一条同形状
/// 建议（S 版有 `when`、D 版是兜底，合并成 `vary` 会丢掉"哪条是兜底"的直观性）。
/// arm64 7 → 9（2026-10-24，v27 M6-98）：新增的 `Load`/`Store` 各两条（32/64 位分派）
/// 是"只差助记符"的同形状规则——保留两条更直观（与 riscv 的 Fload/Fstore 同理）。
/// arm64 9 → 12（2026-10-24，v27 M6-99）：`Band`/`Bor`/`Bxor` 各多一条窄宽度兜底、
/// `Sextend`/`Uextend` 各 5 条按 (rd, 源宽) 分派的同形状规则、`Select` 2 条（32/64）。
/// 不合并成 `vary`：这些规则靠 `when` 消重比 `vary` 的 zip 更直观（同 riscv 的取舍）。
/// arm64 12 → 19（2026-10-25，v27 M6-100）：`Ishl`/`Ushr`/`Sshr`/`Sdiv`/`Udiv`/`Srem`/
/// `Urem` 各多一条 64/其余 成对（同一取舍）。
/// arm64 → 60（2026-12-02，541907d6 重设计）：寄存器视图/存储目录与 asm 修饰声明重排后，
/// 两条同形状族进入建议清单；仍不合并（建议档不进门槛）。
#[test]
fn vary_candidate_inventory() {
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_string_lossy();
        // 值在 `asm/ratchet/pins.txt`（B2 快照）：`lint.vary_candidates.<isa>`
        let want: usize = read_pins()
            .get(&format!("lint.vary_candidates.{isa}"))
            .unwrap_or_else(|| panic!("快照缺少 lint.vary_candidates.{isa}"))
            .parse()
            .expect("lint.vary_candidates.* 应为整数");
        let opts = LintOpts {
            suggest_vary: true,
            ..Default::default()
        };
        let report = lint_source_opts(&spec.text, &opts).expect("谱合法");
        let n = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-VARY-CANDIDATE")
            .count();
        assert_eq!(n, want, "{isa} 的 vary 建议条数变了：{:?}", report.findings);
        // 默认档必须仍然零结论（建议不进门槛）。
        let plain = lint_source(&spec.text).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-VARY-CANDIDATE"),
            "{isa} 默认档不该给 vary 建议"
        );
    }
}

/// v28 P1-3 的"可合并为族的手写指令"清单（**opt-in** `--suggest`，只建议、不当门槛）。
///
/// 判据：三条以上**手写**指令同形状（同 form、同 `match` 键、同操作数声明、asm 只差助记符）。
/// 数字变了 ⇒ 有人把同形状的手写指令并成了族（好事就同步本快照），或新增/拆出了同形状的块。
/// riscv64 13 → 9 / riscv32 12 → 8（2026-12-05）：`FCVT` 系 32 条手写指令并成四个族
/// （整数←浮点 / 浮点←整数 × 显式 rm / 省略 rm），四条建议随之消失；展开后逐字段相同，
/// 逐指令编码字节的多重集不变（只是声明序变了，见 `asm/ratchet/pins.txt` 的指纹说明）。
/// 其余建议（CSR、访存、移位…）保留手写：那些块按语义各自演进，不强行并族。
#[test]
fn family_candidate_inventory() {
    for (path, spec) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_string_lossy();
        // 值在 `asm/ratchet/pins.txt`（B2 快照）：`lint.family_candidates.<isa>`
        let want: usize = read_pins()
            .get(&format!("lint.family_candidates.{isa}"))
            .unwrap_or_else(|| {
                panic!("快照缺少 lint.family_candidates.{isa}（见 asm/ratchet/pins.txt）")
            })
            .parse()
            .expect("lint.family_candidates.* 应为整数");
        let opts = LintOpts {
            suggest_family: true,
            ..Default::default()
        };
        let report = lint_source_opts(&spec.text, &opts).expect("谱合法");
        let n = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-FAMILY-CANDIDATE")
            .count();
        assert_eq!(n, want, "{isa} 的族建议条数变了：{:?}", report.findings);
        // 默认档必须仍然零结论（建议不进门槛）。
        let plain = lint_source(&spec.text).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-FAMILY-CANDIDATE"),
            "{isa} 默认档不该给族建议"
        );
    }
}

fn host_ops() -> Vec<String> {
    let text = std::fs::read_to_string(root().join("crates/foundation/forge-ir/ops.toml"))
        .expect("读宿主 op 表");
    host_ops_from_toml(&text).expect("解析宿主 op 表")
}

fn coverage(isa: &str, host_ops: &[String]) -> OpsCoverage {
    let path = root().join("isa").join(isa);
    let spec = report::load_spec(&path).expect("加载谱");
    coverage_source(&spec.text, host_ops)
}

fn coverage_source(source: &str, host_ops: &[String]) -> OpsCoverage {
    let opts = LintOpts {
        host_ops: host_ops.to_vec(),
        ..Default::default()
    };
    lint_source_opts(source, &opts)
        .expect("谱合法")
        .ops_coverage
        .expect("给了 host_ops 就有覆盖率口径")
}

/// v21 W5 ⑥：**发行谱不得再用 `[[templates]]`**（模板面已废，唯一复用机制是 `[family.*]`）。
/// 这条守卫把"迁移已归零"锁死——回潮时它红，而不是等到删 TOML 面时才发现。
#[test]
fn shipped_specs_have_no_template_sections() {
    for (path, spec) in common::shipped_specs() {
        let hits = spec
            .text
            .lines()
            .filter(|l| l.trim_start().starts_with("[[templates"))
            .count();
        assert_eq!(
            hits,
            0,
            "{} 仍在用已废弃的 `[[templates]]`（应为 `[family.<名>]`）",
            path.display()
        );
    }
}
