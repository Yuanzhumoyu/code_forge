//! 运行面边界守卫（v19 V1）：`forge-isa-runtime` 不认识、也不得依赖编译管线。
//!
//! 这条不变量是 G1（"任意普通 crate 只依赖 runtime 就能承载一份 ISA 谱"）的地基：
//! 一旦 runtime 反向引用 `forge_codegen`/`pipeline`，拆出去就白拆了。守卫做两件事：
//!
//! 1. **依赖面**：`Cargo.toml` 的 `[dependencies]` 只允许 `forge-ir`、
//!    `forge-abi-model`（调用约定产物/视图）、`forge-compile-model`（请求及对象目标数据）与两个工具库
//!    （`smallvec`/`thiserror`）；出现 `forge-codegen` 直接失败。
//! 2. **源码面**：`src/**` 里不得出现 `forge_codegen` / `crate::pipeline` 之类指向**宿主**
//!    管线的路径（文档注释里提到"管线"这个词是允许的——只查路径形态）。
//!    运行层的管线工厂表已删除，宏中的 `$crate::pipeline` 也不再允许。
//!
//! 反例一出现就红，因此"顺手把 pipeline 的东西塞回 runtime"不会悄悄发生。

use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

#[test]
fn runtime_dependencies_are_pipeline_free() {
    let manifest = std::fs::read_to_string(crate_dir().join("Cargo.toml")).expect("Cargo.toml");
    let deps = manifest
        .split("[dependencies]")
        .nth(1)
        .expect("有 [dependencies] 段")
        .split("\n[")
        .next()
        .expect("段落存在");
    // v23 M2：`forge-abi-model` 在列——它是**产物/视图的 leaf 数据 crate**
    // （`AbiPlan`/`TyView` + 两个规则枚举，依赖只有 serde+forge-ir），
    // 不带引擎、不带规则加载层（toml），更不含编译管线。它的加入正是为了**删掉**
    // 运行面那份手抄镜像（此前"同一事实两处表示"）。
    // 请求选项与优化等级同样只含数据；依赖此 leaf 可避免擦除边界两侧复制枚举，
    // 对象目标共享模型只依赖 IR 与格式编码器，仍不引入优化器或编译器实现。
    let model = std::fs::read_to_string(crate_dir().join("../forge-compile-model/Cargo.toml"))
        .expect("共享请求模型 manifest");
    let object = std::fs::read_to_string(crate_dir().join("../forge-object-model/Cargo.toml"))
        .expect("对象模型 manifest");
    for (manifest, allowed) in [
        (&model, &["forge-object-model"][..]),
        (&object, &["forge-ir", "object"][..]),
    ] {
        let dependencies = manifest.split("[dependencies]").nth(1).expect("模型依赖段");
        for line in dependencies
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let name = line.split('=').next().unwrap().trim();
            assert!(allowed.contains(&name), "数据模型不能间接引入管线：{line}");
        }
    }
    let allowed = [
        "forge-ir",
        "forge-abi-model",
        "forge-compile-model",
        "smallvec",
        "thiserror",
    ];
    let mut seen = 0;
    for line in deps.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name = line.split(['=', ' ']).next().unwrap_or("");
        assert!(
            allowed.contains(&name),
            "forge-isa-runtime 只允许依赖 {allowed:?}，多了 `{name}`——运行面不得反向依赖编译管线"
        );
        seen += 1;
    }
    assert!(seen > 0, "没解析到任何依赖？守卫失效");
}

#[test]
fn runtime_sources_never_reference_the_pipeline() {
    let mut checked = 0usize;
    for entry in walk(&crate_dir().join("src")) {
        let text = std::fs::read_to_string(&entry).expect("读源文件");
        // 只查**代码行**：文档注释里提到"管线/宿主"是允许的，路径形态才是硬约束。
        for (no, line) in text.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            if let Some(needle) = pipeline_hits(line).first() {
                panic!(
                    "{}:{} 出现了 `{needle}`：运行面不得引用宿主编译管线",
                    entry.display(),
                    no + 1
                );
            }
        }
        checked += 1;
    }
    assert!(checked >= 10, "只扫到 {checked} 个文件？路径不对");
}

/// 源码行里指向**宿主管线**的路径。
fn pipeline_hits(line: &str) -> Vec<&'static str> {
    let mut hits = Vec::new();
    if line.contains("forge_codegen") {
        hits.push("forge_codegen");
    }
    if line.contains("crate::pipeline") {
        hits.push("crate::pipeline");
    }
    hits
}

/// 守卫自身的判据（防止"修假阳性"修成"永远不报"）。
#[test]
fn pipeline_matcher_rejects_macro_paths_too() {
    assert_eq!(pipeline_hits("$crate::pipeline::compile(request)").len(), 1);
    assert_eq!(pipeline_hits("use crate::pipeline::emit;").len(), 1);
    assert_eq!(
        pipeline_hits("let a = $crate::pipeline::x; let b = crate::pipeline::y;").len(),
        1
    );
    // 源文件里路径形态由 rustfmt 归一（`crate::pipeline`），带空格的写法不匹配——
    // 匹配器只管真实源码形态，不为不可能的写法加复杂度。
    assert!(pipeline_hits("let p = crate :: pipeline;").is_empty());
    assert_eq!(
        pipeline_hits("fn f() { forge_codegen::arch::ensure_all(); }").len(),
        1
    );
    assert_eq!(
        pipeline_hits("//! 文档里可以提 crate::pipeline 与 forge_codegen").len(),
        2,
        "匹配器本身不管注释——注释由调用方按 `//` 前缀跳过"
    );
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = forge_test_model::filesystem::read_dir(&d);
        for e in rd {
            let p = e.path();
            if forge_test_model::filesystem::is_directory(&e) {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    out
}
