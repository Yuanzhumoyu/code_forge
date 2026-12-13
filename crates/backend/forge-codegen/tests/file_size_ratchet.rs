//! **管线规模棘轮 + 分层守卫**（v25 M4）。
//!
//! ## 为什么
//!
//! 立项证据（v25 方案 §1 E7）：`compiler.rs` 1616 行、`regalloc_bt.rs` 1544、`va_expand.rs` 1113、
//! `agg_call.rs` 690——**读改成本高、评审难**。M4 按职责把它们切成目录（模块名不变 ⇒ 调用点零改动），
//! 并把"多大算大"变成**可执行的数字**：
//!
//! 1. `file_size_ratchet`：`src/pipeline/**` 与 `src/runtime/**` 的每个**生产**文件都必须
//!    ≤ 签入的上限（缺省 700 行）；`#[cfg(test)] mod X;` 声明出来的测试文件整份跳过
//!    （v30 M3：JIT 测试从 `runtime/jit.rs` 拆到 `runtime/jit/tests.rs` 后，生产文件才受约束）；
//!    上限**只许按实测下调**（与 asm 计数棘轮同一纪律）——要放行更大的文件必须显式改表并给出理由；
//! 2. `leaf_modules_do_not_depend_on_the_driver`：`legalize/**`、`va_expand/**`、`regalloc_bt/**`
//!    是**叶子**（它们只提供 pass / 展开 / 分配），不得依赖编译会话 `compiler`/`session`。
//!    这条把"调用点抄次序/抄状态"的旧毛病挡在门外（v23 M6 起 legalize 就不再依赖 `compiler.rs`）。

use std::collections::{BTreeMap, BTreeSet};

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

/// 该文件是否由 `#[cfg(test)] mod X;` 声明（测试专属文件整份跳过规模棘轮）。
///
/// 判定方式：向上找声明它的模块根（同目录 `mod.rs` 或 `../<dir名>.rs`），
/// 看那条 `mod <stem>;` 前最近的非空行是不是 `#[cfg(test)]`。
fn is_cfg_test_module(path: &std::path::Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some(dir) = path.parent() else {
        return false;
    };
    let decl_name = format!("mod {stem};");
    let mut candidates = vec![dir.join("mod.rs")];
    if let Some(parent_name) = dir.file_name() {
        candidates.push(dir.with_file_name(format!("{}.rs", parent_name.to_string_lossy())));
    }
    for decl in candidates {
        if decl == path {
            continue;
        }
        let Some(text) = forge_test_model::filesystem::optional_text(&decl) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line.trim() != decl_name {
                continue;
            }
            for prev in lines[..i].iter().rev() {
                let p = prev.trim();
                if p.is_empty() || p.starts_with("//") {
                    continue;
                }
                return p == "#[cfg(test)]";
            }
        }
    }
    false
}

/// 超过缺省上限的文件（相对 `crates/backend/forge-codegen/src/`）：实测值即上限。
///
/// 纪律：**只许下调**。要把某条上限调高，必须在这里写清"为什么这个文件必须长"。
const BUDGETS: [(&str, usize); 5] = [
    // 分配器状态机：`BtState` 的 13 个字段 + 17 个方法构成一台状态机，切开会把
    // "谁改了哪个字段"拆散（M4 只切出 spill/tests；再切需先把状态字段收敛成内聚子结构）。
    // 944 = 切分后实测（比初测 +3：跨模块可见性把 13 字段 / 17 方法标成 `pub(super)`）。
    // +6（v27 M6-91，P4）：`peak_active` 的字段/初始化/三处更新（寄存器压力峰值观测）。
    // +1（v27 M6-95）：`AllocResult.callee_saved_bytes` 的初值（spill 基点与 move_args 同源）。
    ("pipeline/regalloc_bt/state.rs", 951),
    // 生成物 lowering 的宿主侧辅助（与谱面规则一一对应）。
    ("pipeline/lowering.rs", 835),
    // 物化相：按指令序单遍改写，条目按 IR 形态分段，切开反而难对照。
    ("pipeline/legalize/materialize.rs", 657),
    // va 展开主体：`expand_start` + `expand_arg` 共享局部不变量（游标推进次序）。
    // v31（+9）：win64 cursor 的 Inttoptr、Icmp 的 BOOL 结果、聚合档提前返回的说明。
    ("pipeline/va_expand/expand.rs", 630),
    // 编译会话入口（v30 M2：前置门/合法化批次/命名计时已外提；v31 +1 行传 verify 开关）。
    // v32 M1（+22）：`compile_with_jit_sig` 公共出口 + 合法化后 ABI 签名捕获。
    // +5（2026-12-13）：宿主提供的跨函数内联表接入（`for_level_with_shared_table`
    //   分支与注释）——表来自请求边界，会话不推断、不重建。
    ("pipeline/compiler/mod.rs", 461),
];

/// 缺省上限：新文件超过它就必须进 [`BUDGETS`] 并写明理由。
const DEFAULT_MAX: usize = 700;

/// **规模棘轮**：每个文件 ≤ 签入上限（只许下调）。
#[test]
fn file_size_ratchet() {
    let root = repo_root();
    let base = root.join("crates/backend/forge-codegen/src");
    let mut files = Vec::new();
    rs_files(&base.join("pipeline"), &mut files);
    rs_files(&base.join("runtime"), &mut files);

    let table: BTreeMap<&str, usize> = BUDGETS.into_iter().collect();
    let mut over: Vec<String> = Vec::new();
    let mut hit: BTreeMap<&str, bool> = table.keys().map(|k| (*k, false)).collect();

    for p in &files {
        if is_cfg_test_module(p) {
            continue;
        }
        let rel = p
            .strip_prefix(&base)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/");
        let n = std::fs::read_to_string(p)
            .map(|t| t.lines().count())
            .unwrap_or(0);
        let cap = table.get(rel.as_str()).copied().unwrap_or(DEFAULT_MAX);
        if let Some(flag) = hit.get_mut(rel.as_str()) {
            *flag = true;
        }
        if n > cap {
            over.push(format!("{rel}: {n} 行 > 上限 {cap}"));
        }
    }
    assert!(
        over.is_empty(),
        "管线文件超出规模棘轮（要放行就进 BUDGETS 并写明理由；只许按实测下调）：\n{}",
        over.join("\n")
    );
    // 白名单条目必须被命中（死条目说明文件没了，规则已不适用）。
    let dead: Vec<&str> = hit
        .iter()
        .filter(|(_, seen)| !**seen)
        .map(|(k, _)| *k)
        .collect();
    assert!(
        dead.is_empty(),
        "BUDGETS 里的死条目（文件已不存在）：{dead:?}"
    );
}

/// **叶子模块不得依赖编译会话**：`legalize/**`、`va_expand/**`、`regalloc_bt/**` 只能被
/// 驱动调用，不得反向依赖 `compiler`/`session`。
///
/// 为什么值钱：v23 之前合法化把"次序/状态"抄在调用点旁边，于是 pass 次序变成隐式契约
/// （v23 收尾的四个缺陷同源）。叶子纪律把"谁能决定次序"钉在一处。
#[test]
fn leaf_modules_do_not_depend_on_the_driver() {
    let root = repo_root();
    let base = root.join("crates/backend/forge-codegen/src/pipeline");
    let mut hits: Vec<String> = Vec::new();
    for leaf in ["legalize", "va_expand", "regalloc_bt"] {
        let mut files = Vec::new();
        rs_files(&base.join(leaf), &mut files);
        for p in files {
            let text = forge_test_model::filesystem::read_text(&p);
            for (i, line) in text.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if line.contains("crate::pipeline::compiler")
                    || line.contains("crate::pipeline::session")
                    || line.contains("crate::CompileSession")
                {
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
        "叶子模块反向依赖了编译会话（次序/状态应只由驱动持有）：\n{}",
        hits.join("\n")
    );
}

/// 取某小节里"第一列是反引号内容"的表格行（`| `x` | y |`）。
fn doc_rows(doc: &str, heading_contains: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in doc.lines() {
        if line.starts_with("## ") {
            inside = line.contains(heading_contains);
            continue;
        }
        if !inside {
            continue;
        }
        let l = line.trim();
        if !l.starts_with("| `") {
            continue;
        }
        let cells: Vec<String> = l
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().trim_matches('`').to_string())
            .collect();
        out.push(cells);
    }
    out
}

/// **规模棘轮与契约文档双向相等**（v25 M5）：文档的"规模棘轮"表就是 [`BUDGETS`]，
/// "哪些目录切过"与树上的目录一致——改其一不改另一个就红。
#[test]
fn ratchet_table_matches_doc() {
    let root = repo_root();
    let doc_path = root.join("docs/reference/backend-pipeline.md");
    let doc = std::fs::read_to_string(&doc_path)
        .unwrap_or_else(|e| panic!("读不到 {}：{e}", doc_path.display()));

    // 规模表： (文件, 上限)
    let doc_budgets: BTreeMap<String, usize> = doc_rows(&doc, "规模棘轮")
        .into_iter()
        .filter(|r| r.len() >= 2 && r[1].chars().all(|c| c.is_ascii_digit()) && !r[1].is_empty())
        .map(|r| (r[0].clone(), r[1].parse().expect("上限是数字")))
        .collect();
    let code_budgets: BTreeMap<String, usize> = BUDGETS
        .iter()
        .map(|(f, n)| ((*f).to_string(), *n))
        .collect();
    assert_eq!(
        doc_budgets, code_budgets,
        "契约文档的规模棘轮表与 `BUDGETS` 不一致（改其一必须改另一个）"
    );
    assert_eq!(
        code_budgets.len(),
        BUDGETS.len(),
        "BUDGETS 里有重复文件条目"
    );

    // 目录表：切过的四个目录（文档里写成 `pipeline/xxx/`）
    let doc_dirs: BTreeSet<String> = doc_rows(&doc, "模块边界与规模棘轮")
        .into_iter()
        .map(|r| r[0].clone())
        .filter(|p| p.starts_with("pipeline/") && p.ends_with('/'))
        .collect();
    let want_dirs: BTreeSet<String> = [
        "pipeline/compiler/",
        "pipeline/regalloc_bt/",
        "pipeline/va_expand/",
        "pipeline/legalize/agg_call/",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    assert_eq!(doc_dirs, want_dirs, "契约文档的模块目录表与切分现状不符");
    // 这些目录在树上必须真的存在（死条目也红）
    for d in &want_dirs {
        let abs = root.join("crates/backend/forge-codegen/src").join(d);
        assert!(abs.is_dir(), "文档列出的目录不存在：{}", abs.display());
    }
}
