//! 文本解析器拆分守卫（S1.1）。
//!
//! 历史背景：解析器原与打印机一起由 `features = ["text"]` 门控（v3 S7）。
//! S1.1 起解析器（logos + lalrpop）已移到独立 crate `forge-ir-llvm-parser`，
//! 只作消费者的 dev-dependency；`forge-ir` 的普通依赖图不再含
//! `logos`/`lalrpop`。这个边界靠"能编译"验证不了——只要有人把 parser 模块、
//! 依赖或 feature 加回 `forge-ir`，冷构建收益会悄悄消失。所以这里做源码级断言：
//!
//! 1. `forge-ir` 没有 parser 源码/模块声明，核心源码也不得引用 `text::parser`；
//! 2. `forge-ir` 的 Cargo.toml 不含 `logos`/`lalrpop-util`/`lalrpop`，也没有
//!    `text` feature；
//! 3. `build.rs` 不生成 LALRPOP 表；
//! 4. `forge-ir-llvm-parser` 存在、依赖 `forge-ir`、build-dep 含 `lalrpop`；
//! 5. `forge-codegen` 的普通 `[dependencies]` 不得出现 `forge-ir-llvm-parser`
//!    （只允许在 `[dev-dependencies]`）。
//!
//! 行为侧证据由门禁的 `cargo check -p forge-ir --lib` 与 `cargo tree` 提供；
//! 测试进程内不再嵌套跑 cargo（会撞构建锁）。

use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(manifest_dir().join(rel))
        .unwrap_or_else(|e| panic!("读不到 {rel}：{e}"))
}

fn collect_core_sources(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("读不到 {}：{e}", dir.display()));
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "text") {
                continue; // 文本层本体（`src/text/`）
            }
            collect_core_sources(&p, root, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p.strip_prefix(root).unwrap_or(&p).to_path_buf());
        }
    }
}

/// `[section]` 段内的行（下一个段头之前）。
fn section<'a>(manifest: &'a str, name: &str) -> Vec<&'a str> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in manifest.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            inside = t == name;
            continue;
        }
        if inside {
            out.push(line);
        }
    }
    out
}

/// **守卫 1**：parser 源码/模块不在 `forge-ir` 里，核心源码不引用解析器。
#[test]
fn parser_sources_are_not_in_forge_ir() {
    assert!(
        !manifest_dir().join("src/text/parser").exists(),
        "`src/text/parser` 必须移入 `forge-ir-llvm-parser`（S1.1）"
    );
    let text_mod = read("src/text/mod.rs");
    assert!(
        !text_mod.contains("pub mod parser"),
        "`src/text/mod.rs` 不得再声明 parser 模块"
    );

    let src = manifest_dir().join("src");
    let mut files = Vec::new();
    collect_core_sources(&src, &src, &mut files);
    assert!(
        files.len() > 20,
        "核心源文件数异常（{} 个）——遍历逻辑可能失效",
        files.len()
    );
    let mut hits = Vec::new();
    for rel in &files {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let text = read(&format!("src/{rel_str}"));
        for (i, line) in text.lines().enumerate() {
            for needle in ["text::parser", "crate::text::parser"] {
                if line.contains(needle) {
                    hits.push(format!("src/{rel_str}:{}: {}", i + 1, line.trim()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "forge-ir 核心引用了已拆出的解析器——普通依赖图会被拉回 logos/lalrpop:\n{}",
        hits.join("\n")
    );
}

/// **守卫 2**：manifest 不再带 parser 依赖与 `text` feature。
#[test]
fn manifest_has_no_parser_dependencies() {
    let cargo = read("Cargo.toml");
    for banned in ["logos", "lalrpop-util", "lalrpop", "optional = true"] {
        assert!(
            !cargo.contains(banned),
            "`forge-ir/Cargo.toml` 不得再出现 `{banned}`（解析器依赖已移出）"
        );
    }
    assert!(
        !cargo.contains("[features]"),
        "`text` feature 已删除（打印机无额外依赖）；不要重新引入门控"
    );
}

/// **守卫 3**：`build.rs` 只生成指令元数据，不再跑 LALRPOP。
#[test]
fn build_script_does_not_generate_lalrpop() {
    let build = read("build.rs");
    assert!(
        !build.contains("lalrpop"),
        "`build.rs` 不得再调用 lalrpop（语法表由 forge-ir-llvm-parser 生成）"
    );
    assert!(
        !build.contains("CARGO_FEATURE_TEXT"),
        "`CARGO_FEATURE_TEXT` 门控已随 feature 删除"
    );
    assert_eq!(
        build.matches("generate_opcode_table();").count(),
        1,
        "指令元数据生成应恰好调用一次"
    );
}

/// **守卫 4**：解析器 crate 存在且依赖方向正确。
#[test]
fn parser_crate_exists_with_expected_shape() {
    let root = manifest_dir().join("../forge-ir-llvm-parser");
    let cargo = std::fs::read_to_string(root.join("Cargo.toml"))
        .unwrap_or_else(|e| panic!("读不到解析器 crate 的 Cargo.toml：{e}"));
    assert!(
        cargo.contains("forge-ir = { path = \"../forge-ir\" }"),
        "解析器 crate 必须普通依赖 forge-ir"
    );
    let build_deps = section(&cargo, "[build-dependencies]").join("\n");
    assert!(
        build_deps.contains("lalrpop"),
        "解析器 crate 的 build-dependencies 必须含 lalrpop"
    );
    assert!(
        root.join("src/grammar.lalrpop").exists(),
        "解析器 crate 必须自带 grammar.lalrpop"
    );
}

/// **守卫 5**：消费者只允许把解析器放 dev-dependencies。
#[test]
fn consumers_keep_parser_out_of_normal_dependencies() {
    let codegen = manifest_dir().join("../../backend/forge-codegen/Cargo.toml");
    let text = std::fs::read_to_string(&codegen)
        .unwrap_or_else(|e| panic!("读不到 forge-codegen/Cargo.toml：{e}"));
    let normal = section(&text, "[dependencies]").join("\n");
    assert!(
        !normal.contains("forge-ir-llvm-parser"),
        "forge-codegen 的普通 [dependencies] 不得出现解析器（只允许 dev-dependencies）"
    );
    let dev = section(&text, "[dev-dependencies]").join("\n");
    assert!(
        dev.contains("forge-ir-llvm-parser"),
        "forge-codegen 的测试需要解析器作为 dev-dependency"
    );
}

/// **守卫 6**：`text` 模块无条件编译（没有 feature 门控残留）。
#[test]
fn text_module_is_unconditional() {
    let lib = read("src/lib.rs");
    assert_eq!(
        lib.matches("pub mod text;").count(),
        1,
        "`pub mod text;` 应恰好声明一次"
    );
    assert!(
        !lib.contains("#[cfg(feature = \"text\")]"),
        "`text` feature 已删除，模块不得再被 cfg 门控"
    );
}
