//! **观测开关台账守卫**（v24 M4 立，v26 M1 扩到两侧）：`diagnostics::KNOBS`、
//! 生产查询及消费映射、`docs/reference/backend-pipeline.md` 的表格
//! **三方双向相等**。
//!
//! ## 为什么是三方 + 双向
//!
//! 病根是一个**静默失效**：旧 `trace_enabled` 的白名单漏了一个名字，那个开关就恒为假、
//! 探针一句不打印而没人发现（`FORGE_TRACE_AGG` 死了几个月，`FORGE_TRACE_M4` 同病；
//! 白名单里的 `FORGE_TRACE_ISEL` 则一处调用点都没有——死条目）。所以这条守卫要同时钉住：
//!
//! 1. **源码**：`knob("FORGE_TRACE_X")`、`trace_enabled("X")` 与消费的 `Trace` 映射 —— 真实用到的开关
//!    （含**直读** `env::var_os("FORGE_TRACE_X")` 的写法：v26 M1 之前有 4 处绕过台账）；
//! 2. **台账**：`forge_isa_runtime::diagnostics::KNOBS` —— 我们声称拥有的开关与用途；
//! 3. **文档**：契约文档「观测开关」小节的表 —— 使用者看到的清单。
//!
//! 任一面多一条或少一条都红：源码多 ⇒ 漏登记（正是旧病）；台账多 ⇒ 死条目
//! （`FORGE_TRACE_ISEL` 就是这样）；文档多/少 ⇒ 承诺与实现分叉。
//!
//! 另外钉住 M4 的验收判据：全仓 `TRACE_KEYS` == 0（旧白名单不许回潮）。

use std::collections::BTreeSet;
#[path = "common/production_source.rs"]
mod production_source;
#[path = "common/trace_calls.rs"]
mod trace_calls;

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

/// 台账里的名字——**直接读类型**（不再解析源码文本：台账已下沉，`Knob.name` 是公开字段）。
fn table_knobs() -> BTreeSet<String> {
    forge_isa_runtime::diagnostics::KNOBS
        .iter()
        .map(|k| k.name.to_string())
        .collect()
}

fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = forge_test_model::filesystem::read_dir(dir);
    for e in entries {
        let p = e.path();
        if forge_test_model::filesystem::is_directory(&e) {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// 生产查询与实际消费的 Trace 映射。测试项、提示、台账和删除名称不满足契约。
fn source_knobs(root: &std::path::Path) -> BTreeSet<String> {
    let mut files = Vec::new();
    rs_files(&root.join("crates"), &mut files);
    rs_files(&root.join("src"), &mut files);
    let mut out = BTreeSet::new();
    for p in &files {
        let Some(file) = production_source::read(p) else {
            continue;
        };
        out.extend(trace_calls::names(&file));
    }
    out
}

/// 文档表格里的开关名（`| \`FORGE_TRACE_X\` | … |`）。
fn doc_knobs(root: &std::path::Path) -> BTreeSet<String> {
    let path = root.join("docs/reference/backend-pipeline.md");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读不到 {}：{e}", path.display()));
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with("| `FORGE_TRACE_") {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        out.insert(cells[0].trim_matches('`').to_string());
    }
    out
}

#[test]
fn trace_knobs_are_bijective() {
    let root = repo_root();
    let table = table_knobs();
    let source = source_knobs(&root);
    let doc = doc_knobs(&root);

    assert!(
        table.len() > 10,
        "台账只有 {} 条——守卫本身失效了？",
        table.len()
    );

    let diff = |a: &BTreeSet<String>, b: &BTreeSet<String>, what: &str, hint: &str| {
        let extra: Vec<_> = a.difference(b).collect();
        let missing: Vec<_> = b.difference(a).collect();
        assert!(
            extra.is_empty() && missing.is_empty(),
            "{what} 不一致：\n  多出 {extra:?}\n  缺少 {missing:?}\n  {hint}"
        );
    };
    diff(
        &source,
        &table,
        "源码字面量 vs `diagnostics::KNOBS` 台账",
        "源码多 ⇒ 漏登记（旧病的形状：恒为假、静默失效）；台账多 ⇒ 死条目（如当年的 FORGE_TRACE_ISEL）",
    );
    diff(
        &doc,
        &table,
        "文档表格 vs `diagnostics::KNOBS` 台账",
        "文档是使用者看到的承诺；分叉就是当年\"文档承诺可见、实际看不见\"",
    );
}

/// M4 验收判据：**全仓 `TRACE_KEYS` == 0**（旧白名单不许回潮）。
#[test]
fn old_whitelist_is_gone() {
    let root = repo_root();
    let mut hits: Vec<String> = Vec::new();
    let mut stack = vec![root.join("crates")];
    while let Some(dir) = stack.pop() {
        let entries = forge_test_model::filesystem::read_dir(&dir);
        for e in entries {
            let p = e.path();
            if forge_test_model::filesystem::is_directory(&e) {
                stack.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs") {
                continue;
            }
            // **本守卫文件自身**必须写出旧名（否则无从检查）⇒ 跳过它自己。
            if p.file_name().is_some_and(|n| n == "trace_knobs.rs") {
                continue;
            }
            let text = forge_test_model::filesystem::read_text(&p);
            for (i, line) in text.lines().enumerate() {
                if line.contains("TRACE_KEYS") {
                    hits.push(format!(
                        "{}:{}: {}",
                        p.strip_prefix(&root).unwrap_or(&p).display(),
                        i + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "旧的 `TRACE_KEYS` 白名单回潮了（v24 M4 已改为开放查询 + `KNOBS` 台账）：\n{}",
        hits.join("\n")
    );
}

#[test]
fn frontend_and_ir_only_read_environment_at_configuration_entry() {
    use syn::visit::Visit;
    #[derive(Default)]
    struct EnvironmentPaths(Vec<String>);
    impl<'ast> Visit<'ast> for EnvironmentPaths {
        fn visit_path(&mut self, path: &'ast syn::Path) {
            let parts = path
                .segments
                .iter()
                .map(|part| part.ident.to_string())
                .collect::<Vec<_>>();
            if parts.len() > 1 && parts.iter().any(|part| part == "env") {
                self.0.push(parts.join("::"));
            }
            syn::visit::visit_path(self, path);
        }
        fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
            fn imports(tree: &syn::UseTree, mut parts: Vec<String>, paths: &mut Vec<String>) {
                match tree {
                    syn::UseTree::Path(path) => {
                        parts.push(path.ident.to_string());
                        imports(&path.tree, parts, paths);
                        return;
                    }
                    syn::UseTree::Group(group) => {
                        for tree in &group.items {
                            imports(tree, parts.clone(), paths);
                        }
                        return;
                    }
                    syn::UseTree::Name(name) => parts.push(name.ident.to_string()),
                    syn::UseTree::Rename(rename) => parts.push(rename.ident.to_string()),
                    syn::UseTree::Glob(_) => parts.push("*".into()),
                }
                if parts.len() > 1 && parts.iter().any(|part| part == "env") {
                    paths.push(parts.join("::"));
                }
            }
            imports(&item.tree, Vec::new(), &mut self.0);
        }
    }
    let root = repo_root();
    let entry = root.join("crates/tools/forge-rustc/src/compile/configuration.rs");
    let mut files = Vec::new();
    for directory in [
        "crates/tools/forge-rustc/src",
        "crates/foundation/forge-ir/src",
    ] {
        rs_files(&root.join(directory), &mut files);
    }
    let mut entries = 0;
    for path in files {
        let Some(file) = production_source::read(&path) else {
            continue;
        };
        let mut reads = EnvironmentPaths::default();
        reads.visit_file(&file);
        if path == entry {
            assert_eq!(
                reads.0,
                ["std::env::vars_os"],
                "configuration must capture once"
            );
            entries += 1;
        } else {
            assert!(
                reads.0.is_empty(),
                "deep environment access in {}: {:?}",
                path.display(),
                reads.0
            );
        }
    }
    assert_eq!(entries, 1, "configuration entry was not inspected");
    // 早期测试模块不能遮掉后续生产读取；直接导入也必须被守卫发现。
    let file = production_source::parse(
        "#[cfg(test)] mod tests { fn test() { std::env::var_os(\"IGNORED\"); } }\nuse std::env; fn later(env: &str) { let _ = env; env::var_os(\"FORGE_TRACE_IR\"); }",
    ).unwrap();
    let mut reads = EnvironmentPaths::default();
    reads.visit_file(&file);
    assert_eq!(reads.0, ["std::env", "env::var_os"]);
    let file =
        production_source::parse("use std::{env::var_os as read, env as process_env};").unwrap();
    let mut reads = EnvironmentPaths::default();
    reads.visit_file(&file);
    assert_eq!(reads.0, ["std::env::var_os", "std::env"]);
}
