//! LLVM 官方 test/Assembler 语料的解析／校验回归。
//! 2026-11-08：452 条中 181 条正向可解析，254 条负向全部拒绝，17 条正向
//! 因未支持或不可表示的布局／语义拒绝；不能把可解析等同于可编译或执行。
//!
//! 用例来自 llvm/llvm-project，只保留 .ll 文本。负向按 RUN 指令及文件名分类，
//! parse 或 verify 任一拒绝即通过；正向 split-file 只读取首子模块。
//! 正向失败逐条打印原因，文本保真另由 corpus_roundtrip 按其既有分类检查。
//! 当前正向下界和负向零误接受按实测设定，避免宽松阈值掩盖语义校验丢失。

use forge_ir::text::parser::parse_module;
use forge_ir::verify::Verifier;
use std::fs;
use std::path::Path;

/// 负向用例（`RUN: not llvm-as`）——预期 parse 或 verify 拒绝。
/// 判定：优先扫描文件头 RUN 指令（比文件名关键字可靠——cmpxchg-ordering-3
/// 等负向用例文件名不含 error/invalid）；文件名关键字作为辅助，但**仅当文件头
/// 确实跑 llvm-as（无 not）或为 split-file 多子模块**（not llvm-as 在子模块
/// RUN 行,文件头 6 行内不可见——ptrtoaddr-invalid-constexpr）时生效；
/// RUN 为 opt/llvm-dis 等转换器的文件（invalid-debug-info-version.ll：
/// `RUN: opt < %s -S`，接受输入）归正向。
fn is_negative(name: &str, src: &str) -> bool {
    if src.lines().take(6).any(|l| l.contains("not llvm-as")) {
        return true;
    }
    let has_asm_run = src.lines().take(6).any(|l| l.contains("llvm-as"));
    let is_split = src.lines().take(6).any(|l| l.contains("split-file"));
    (name.contains("error")
        || name.contains("parse-error")
        || name.contains("invalid")
        || name.contains("redefinition"))
        && (has_asm_run || is_split)
}

/// 模块是否通过 verify（任一函数报错即失败）。
fn module_verifies(module: &forge_ir::Module) -> bool {
    let ctx = module.types.clone();
    module.iter_functions().all(|f| {
        let mut v = Verifier::with_ctx(ctx.clone());
        v.verify(f).is_ok()
    })
}

#[test]
fn llvm_assembler_cases_parse() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/llvm_assembler_cases");
    let mut ok = 0usize;
    let mut neg_ok = 0usize; // 负向用例被误接受（应拒绝）
    let mut neg_rejected = 0usize; // 负向用例正确拒绝
    let mut fails: Vec<(String, String)> = Vec::new();
    for entry in fs::read_dir(&dir).expect("cases dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".ll") {
            continue;
        }
        let src = fs::read_to_string(entry.path()).expect("read");
        // split-file 预处理（第二十二轮）：正向 split-file 用例以 `;--- name`
        // 分隔多子模块（symbolic-addrspace.ll 首子模块 valid.ll 为正向）,
        // forge 单模块 parse 全文件致同名全局冲突——仅正向文件取首子模块;
        // 负向 split-file 文件保持全文件 parse（首子模块判定混杂,取首致
        // +26 误接受漂移,实测回滚）
        let src = if is_negative(&name, &src) {
            src
        } else {
            src.split(";---").next().unwrap_or(&src).to_string()
        };
        // 正向：parse 通过即算通过；负向：parse+verify 双重拒绝（任一报错即正确拒绝）
        let parsed = parse_module(&src);
        if is_negative(&name, &src) {
            let accepted = match &parsed {
                Ok(m) => module_verifies(m),
                Err(_) => false,
            };
            if accepted {
                neg_ok += 1;
            } else {
                neg_rejected += 1;
            }
        } else if parsed.is_ok() {
            ok += 1;
        } else {
            let err_brief = match &parsed {
                Err(e) => format!("{e}").chars().take(130).collect::<String>(),
                _ => String::new(),
            };
            fails.push((name, err_brief));
        }
    }
    eprintln!(
        "llvm_assembler_cases: parse ok {ok}/452(负向正确拒绝 {neg_rejected}，误接受 {neg_ok})"
    );
    for (n, e) in fails.iter() {
        let brief = e
            .split('\n')
            .next()
            .unwrap_or("")
            .chars()
            .take(110)
            .collect::<String>();
        eprintln!("  FAIL {n}: {brief}");
    }
    // 误接受名单（负向用例被 parse+verify 误接受——分类辅助）
    let mut neg_list: Vec<String> = Vec::new();
    for entry in fs::read_dir(&dir).expect("cases dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".ll") {
            continue;
        }
        let src = fs::read_to_string(entry.path()).expect("read");
        if is_negative(&name, &src)
            && let Ok(m) = parse_module(&src)
            && module_verifies(&m)
        {
            let first = src
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string();
            neg_list.push(format!("  MISACCEPT {name}: {first}"));
        }
    }
    for l in neg_list {
        eprintln!("{l}");
    }
    assert!(
        ok >= 181,
        "需要 ≥181 个 LLVM 官方正向用例 parse 通过(2026-11-08 基线), 实际 {ok}"
    );
    // 2026-11-08 实测 254 个负向全部拒绝。旧上限 80 已无法阻止校验丢失，
    // 因此按本次实测收紧；新增语法不能重新接纳这些非法输入。
    assert_eq!(neg_ok, 0, "负向用例必须全部拒绝，实际误接受 {neg_ok}");
}
