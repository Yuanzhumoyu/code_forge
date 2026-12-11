//! `validate --strict-overlap` 的**清单快照**（v19 V6b）。
//!
//! 2026-11-08：谓词域与扩展条件共同参与包含关系。明确的特化 + 兜底不再
//! 被误报为部分重叠；剩余 x86 19、arm64 4、riscv64 0，仍是可选评审清单。
//! 数字变化需要复核规则或判定语义，不自动刷新快照。
//!
//! 注意：**默认档必须仍然零结论**（严格档是纯 opt-in，不得影响历史行为）。

use std::path::{Path, PathBuf};

use forge_isa_dsl::report;
mod common;
#[path = "common/pins.rs"]
mod pins;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn overlaps(isa: &str, strict: bool) -> usize {
    let path = root().join("isa").join(isa);
    let opts = report::RunOpts {
        strict_overlap: strict,
        ..Default::default()
    };
    let (diags, _) = report::validate_file_opts(&path, &opts);
    diags.iter().filter(|d| d.code == "DSL-OVERLAP").count()
}

#[test]
fn strict_overlap_inventory_matches_snapshot() {
    // arm64 2 → 0（2026-10-24，v27 M6-98）：`Iconst` 的 6 条规则去掉 `rd` 谓词、
    // 按值域单一分派（16 位内 MOVN/MOVZ + 域外 movz/movk 全片），原先
    // "rd=64 特化 + rd 无关兜底" 的两处部分重叠随之消失——不是 when 写窄。
    // arm64 0 → 9（2026-10-24，v27 M6-99）：`Sextend`/`Uextend`/`Select`/`Band`/
    // `Bor`/`Bxor` 新增"窄宽度特化 + 无 when 兜底"成对规则（与 riscv 的
    // `{rs1_width=32} + 兜底` 同款合法写法；兜底覆盖的是未显式列出的窄宽度）。
    // arm64 9 → 16（2026-10-25，v27 M6-100）：`Ishl`/`Ushr`/`Sshr`/`Sdiv`/`Udiv`/
    // `Srem`/`Urem` 各按 64/其余 成对（同样"特化 + 兜底"）。`Fma`/`Fceil`/`Ffloor`/`Fconst`\n    // 又各多一对（M6-102）⇒ 9 → 16 → 18。
    // 2026-11-07：RV64 转换取消四个固定宽度特例；x86 去掉扩展特例并新增全宽 Sshr，净值不变。
    // AArch64 的六组检查算术规则已由通用计算肢合法化替代。
    // 比较重构：x86 的 i8 特化被通用规则完整包含，不增加部分重叠；
    // AArch64 删除 32 位特化，改为按条件码互斥分组。
    // 位操作统一合法化后，AArch64 Clz 的窄/宽成对规则不再参与重叠统计。
    // 四类整数除法改由通用循环合法化，AArch64 的四组宽/窄规则随之删除。
    // 2026-11-08：RV64 的 Iadd/Isub/Imul 改用低位模运算，各少一对重叠；
    // Fptosi/Fptoui 的三条交叉宽度分派移入通用合法化，再少三对。
    // 2026-11-08：原判定只检查前序包含后序，误计后序兜底包含前序特化。
    // 加入反方向包含证明后分别去掉 13/16/7 对；不修改发行规则或机器码。
    // 2026-12-12：x86 新增 Ishl/Ushr/Sshr 的 imm0<64 特化（常量位移走 imm8），
    // 与无 when 的 CL 兜底构成"特化 + 兜底"的一处部分重叠 ⇒ 22 → 23。
    let inventory = pins::read_pins();
    for (path, _) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_str().unwrap();
        let key = format!("lint.strict_overlap.{isa}");
        let expected: usize = inventory
            .get(&key)
            .unwrap_or_else(|| panic!("缺少 {key}"))
            .parse()
            .unwrap();
        assert_eq!(
            overlaps(isa, true),
            expected,
            "{isa} 部分重叠清单变化须复核谓词域与扩展条件，并同步快照说明"
        );
    }
}

#[test]
fn strict_overlap_is_opt_in_only() {
    for (path, _) in common::shipped_specs() {
        let isa = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            overlaps(isa, false),
            0,
            "{isa} 默认档不该出现 DSL-OVERLAP（严格档必须纯 opt-in）"
        );
    }
}
