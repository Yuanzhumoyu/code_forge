//! **错误分类学守卫**（v25 M2）。
//!
//! ## 病根
//!
//! `IrError::Unsupported` 曾一名三用：**能力缺口**（这台机器/这份约定/这份谱做不了）、
//! **畸形 IR / 内部不变量**（输入坏或代码 bug）、**使用错误**（约定没注册、装载 ISA 不匹配）。
//! 三者对用户的意义完全不同（换约定 / 报 bug / 改调用），混在一个变体里 ⇒ 台查看不见全貌、
//! CI 没法按类分流。而 `IrError::Unimplemented` 与 `Unsupported` 语义重叠（"没实现"就是
//! "做不了"），是纯粹的第二套说法。
//!
//! ## 判据
//!
//! 1. **后端与运行时的 `Unsupported` 一律是能力缺口**：`crates/backend/**` 与
//!    `crates/foundation/forge-isa-runtime/src/**` 里**不允许**出现裸的
//!    `IrError::Unsupported(`／`Unsupported(` 构造——只有 `IrError::capability(ID, …)` 一种出口
//!    （它自己会拼 `[cap:ID]`）。白名单条目必须**被命中**（仓库纪律），且写明理由。
//! 2. **第二套说法已删除**：全仓不再有 `Unimplemented` 变体（自跳过本文件——它必须写出这个词）。
//!
//! 畸形 IR ⇒ `IrError::Internal`；数据/使用错误 ⇒ `IrError::Semantic`；本守卫**不**替它们
//! 判断具体是哪种，只把"缺口必须有身份"这条钉死。

use std::collections::BTreeSet;
use syn::visit::Visit;

#[path = "common/production_source.rs"]
mod production_source;

/// Patterns inspect an existing error; expression paths construct an error or
/// obtain its constructor. Macro input is parsed separately, retaining a strict
/// fallback for opaque syntax instead of silently hiding production code.
fn unsupported_constructors(file: &syn::File) -> Vec<String> {
    #[derive(Default)]
    struct Constructors(Vec<String>);
    impl<'ast> Visit<'ast> for Constructors {
        fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
            if path
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "Unsupported")
            {
                use quote::ToTokens;
                self.0.push(path.to_token_stream().to_string());
            }
            syn::visit::visit_expr_path(self, path);
        }

        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            use syn::parse::Parser;
            if mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "matches")
            {
                let parser = |input: syn::parse::ParseStream<'_>| {
                    let value: syn::Expr = input.parse()?;
                    input.parse::<syn::Token![,]>()?;
                    input.call(syn::Pat::parse_multi_with_leading_vert)?;
                    let guard = if input.peek(syn::Token![if]) {
                        input.parse::<syn::Token![if]>()?;
                        Some(input.parse::<syn::Expr>()?)
                    } else {
                        None
                    };
                    if input.peek(syn::Token![,]) {
                        input.parse::<syn::Token![,]>()?;
                    }
                    Ok((value, guard))
                };
                if let Ok((value, guard)) = parser.parse2(mac.tokens.clone()) {
                    self.visit_expr(&value);
                    if let Some(guard) = guard {
                        self.visit_expr(&guard);
                    }
                    return;
                }
            } else {
                let tokens = &mac.tokens;
                if let Ok(expression) = syn::parse2::<syn::Expr>(quote::quote!((#tokens))) {
                    self.visit_expr(&expression);
                    return;
                }
            }
            let text = mac.tokens.to_string();
            if text
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|s| s == "Unsupported")
            {
                self.0.push(format!("unparsed macro: {text}"));
            }
        }
    }
    let mut visitor = Constructors::default();
    visitor.visit_file(file);
    visitor.0
}

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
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

/// 允许出现裸 `Unsupported(` 的文件（相对仓库根）——每条都要有理由，且必须被命中。
const ALLOWED: [(&str, &str); 0] = [];

/// **后端的 `Unsupported` 一律是能力缺口**（源码级，注释行不算）。
#[test]
fn unsupported_is_always_a_capability() {
    let root = repo_root();
    let mut files = Vec::new();
    rs_files(&root.join("crates/backend"), &mut files);
    rs_files(
        &root.join("crates/foundation/forge-isa-runtime/src"),
        &mut files,
    );

    let mut hits: Vec<String> = Vec::new();
    let mut allowed_hit: BTreeSet<String> = BTreeSet::new();
    for p in files {
        let rel = p
            .strip_prefix(&root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        // 只扫**生产代码**（`src/`）：`tests/` 里允许用裸 `Unsupported` 构造负例
        // （例如台账守卫的"普通失败不算缺口"那条单测）。
        if !rel.contains("/src/") {
            continue;
        }
        let Some(file) = production_source::read(&p) else {
            continue;
        };
        for expression in unsupported_constructors(&file) {
            if ALLOWED.iter().any(|(f, _)| *f == rel) {
                allowed_hit.insert(rel.clone());
                continue;
            }
            hits.push(format!("{rel}: {expression}"));
        }
    }
    assert!(
        hits.is_empty(),
        "后端的 `Unsupported(` 必须是能力缺口（用 `IrError::capability(ID, …)`）；\n\
         畸形 IR ⇒ `Internal`，数据/使用错误 ⇒ `Semantic`：\n{}",
        hits.join("\n")
    );
    // 白名单条目必须被命中：死条目说明规则已不适用（仓库纪律）。
    let want: BTreeSet<String> = ALLOWED.iter().map(|(f, _)| (*f).to_string()).collect();
    assert_eq!(allowed_hit, want, "白名单条目必须被命中：{want:?}");
}

#[test]
fn construction_guard_distinguishes_test_fixtures_and_read_patterns() {
    let file = production_source::parse(
        r#"
        #[cfg(test)] mod tests { fn fixture() { IrError::Unsupported("fixture".into()); } }
        fn inspect(error: IrError) {
            match error { IrError::Unsupported(_) => (), _ => () }
            assert!(matches!(error, IrError::Unsupported(_)));
            assert!(matches!(error, IrError::Unsupported(_) if accepts(error)));
            explain!("Unsupported(text) is documentation");
        }
        fn after_test_module() {
            let _ = IrError::Unsupported
                ("production".into());
            forward!(IrError::Unsupported("macro".into()));
            let constructor = IrError::Unsupported;
        }
    "#,
    )
    .unwrap();
    assert_eq!(unsupported_constructors(&file).len(), 3);
    let guarded = production_source::parse(
        r#"
        fn read(error: IrError) {
            matches!(error, _ if accepts(IrError::Unsupported("guard".into())));
            opaque! { custom => IrError::Unsupported("opaque".into()) }
        }
    "#,
    )
    .unwrap();
    assert_eq!(unsupported_constructors(&guarded).len(), 2);
}

/// **`Unimplemented` 变体已删除**：全仓零出现（自跳过本文件）。
#[test]
fn second_variant_for_not_supported_is_gone() {
    let root = repo_root();
    let mut files = Vec::new();
    rs_files(&root.join("crates"), &mut files);
    let mut hits: Vec<String> = Vec::new();
    for p in files {
        if p.file_name().is_some_and(|n| n == "error_taxonomy.rs") {
            continue;
        }
        let text = forge_test_model::filesystem::read_text(&p);
        for (i, line) in text.lines().enumerate() {
            if line.contains("Unimplemented") {
                hits.push(format!(
                    "{}:{}: {}",
                    p.strip_prefix(&root).unwrap_or(&p).display(),
                    i + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "与 `Unsupported` 重叠的第二套说法回潮了：\n{}",
        hits.join("\n")
    );
}

/// 分类学的**四个类别**（文档表的第一列必须与它逐一相等）。
const TAXONOMY_CLASSES: [&str; 4] = ["capability", "internal", "semantic", "other"];

/// **错误分类学与契约文档双向相等**（v25 M5）：文档"错误分类学"表的第一列 = 上面那四个类别。
#[test]
fn taxonomy_matches_doc() {
    let root = repo_root();
    let doc_path = root.join("docs/reference/backend-pipeline.md");
    let doc = std::fs::read_to_string(&doc_path)
        .unwrap_or_else(|e| panic!("读不到 {}：{e}", doc_path.display()));
    let mut inside = false;
    let mut doc_classes: BTreeSet<String> = BTreeSet::new();
    for line in doc.lines() {
        if line.starts_with("## ") {
            inside = line.contains("错误分类学");
            continue;
        }
        if !inside {
            continue;
        }
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("| `")
            && let Some(end) = rest.find('`')
        {
            doc_classes.insert(rest[..end].to_string());
        }
    }
    let want: BTreeSet<String> = TAXONOMY_CLASSES.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(
        doc_classes, want,
        "契约文档的错误分类学表与守卫冻结的四分类不一致（改分类就同时改文档与这里）"
    );
}
