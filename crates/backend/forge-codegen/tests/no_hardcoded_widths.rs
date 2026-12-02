//! 反回潮守卫：**宿主流水线不得再出现写死的寄存器类**。
//!
//! 背景（2026-09-12 去「寄存器宽度写死」）：宿主的寄存器类/栈槽单位曾写死为
//! x86 的 8 字节（`GPR64`/`FPR64`、栈槽 8 字节对齐、scratch 类 `GPR64`、类表
//! 9 项写死数组），1 字节寄存器 ISA 无法通过元数据表达自己。修完后用本守卫
//! 防止回潮：`src/**`（`#[cfg(test)]` 之前的部分）里出现写死类字面量即失败；
//! 2026-09-23（v19 V1）：生成物运行面（`machine/*`、`LowerCtx`、`AllocResult`）已迁到
//! `forge-isa-runtime`，对应的白名单条目随之迁入该 crate 的同名守卫；本文件只保留
//! 仍住在 forge-codegen 的文件。生产路径没有寄存器类字面量豁免；
//! 测试夹具通过 `#[cfg(test)]` 与生产能力模型分开。
//!
//! 正路：`TargetRegInfo::{addr_class, value_gpr_class, value_fpr_class,
//! slot_bytes, vector_tiers, class_for_type, default_*_class}` 或
//! `LowerCtx` 上的同名字段（由 `CompileState::new` 注入）。

/// 禁止在宿主生产代码里出现的写死类。
///
/// **已知覆盖边界**：只匹配**类字面量**；裸数字宽度（栈槽步长 `8`、帧开销
/// `16`、sret 槽 `72` 等）不在范围内——见
/// `docs/reference/isa-dsl.md` 的「宽度元数据」节（槽单位与保存布局从目标声明派生）；
/// 本守卫不能证明所有地址和访存宽度正确。
const FORBIDDEN: &[&str] = &[
    "RegClass::GPR(8)",
    "RegClass::GPR(16)",
    "RegClass::GPR(32)",
    "RegClass::GPR(64)",
    "RegClass::GPR(128)",
    "RegClass::GPR(256)",
    "RegClass::GPR(512)",
    "RegClass::GPR64",
    "RegClass::FPR(32)",
    "RegClass::FPR(64)",
    "RegClass::FPR(128)",
    "RegClass::FPR(256)",
    "RegClass::FPR(512)",
    "RegClass::FPR64",
    "RegClass::VEC(64)",
    "RegClass::VEC(128)",
    "RegClass::VEC(256)",
    "RegClass::VEC(512)",
    "RegClass::VEC(1024)",
    "RegClass::VEC(2048)",
    "RegClass::KReg(32)",
    "RegClass::KReg(64)",
    "RegClass::KReg(128)",
    "RegClass::KReg(256)",
    "RegClass::KReg(512)",
];

/// 该文件是不是**测试专属模块**（声明它的 `mod` 带 `#[cfg(test)]`）？
///
/// v25 M4 把 `#[cfg(test)] mod tests` 搬成独立文件后，文件内不再有 `#[cfg(test)]` 可截断；
/// 于是改为向上找声明它的模块根：同目录 `mod.rs`、父目录 `mod.rs`，或**目录模块根**
/// `foo/tests.rs` ⇒ `foo.rs`（v30 M3 起 `runtime/jit.rs` 用这种布局）。
fn is_test_only_module(path: &std::path::Path) -> bool {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem == "mod" || stem == "lib" {
        return false;
    }
    let mut cands: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = path.parent() {
        cands.push(dir.join("mod.rs"));
        // 目录模块根：`runtime/jit/tests.rs` 由 `runtime/jit.rs` 里的 `mod tests;` 声明。
        if let Some(dir_name) = dir.file_name() {
            cands.push(dir.with_file_name(format!("{}.rs", dir_name.to_string_lossy())));
        }
        if let Some(up) = dir.parent() {
            cands.push(up.join("mod.rs"));
        }
    }
    for c in cands {
        let Some(text) = forge_test_model::filesystem::optional_text(&c) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim();
            if t == format!("mod {stem};")
                || t == format!("pub mod {stem};")
                || t == format!("pub(crate) mod {stem};")
            {
                let mut j = i;
                while j > 0 {
                    j -= 1;
                    let prev = lines[j].trim();
                    if prev.is_empty() {
                        continue;
                    }
                    if prev == "#[cfg(test)]" {
                        return true;
                    }
                    break;
                }
            }
        }
    }
    false
}

fn scan_dir(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, usize, String)>) {
    let entries = forge_test_model::filesystem::read_dir(dir);
    for e in entries {
        let p = e.path();
        if forge_test_model::filesystem::is_directory(&e) {
            scan_dir(root, &p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            // **测试专属文件整份跳过**（v25 M4 把 `#[cfg(test)] mod tests` 从原文件搬成独立
            // 文件后，文件内不再有 `#[cfg(test)]` 可截断）。识别方式：看**哪个 `mod` 声明带
            // `#[cfg(test)]`**——比按文件名猜精确，也盖得住将来改名的测试模块。
            if is_test_only_module(&p) {
                continue;
            }
            let text = forge_test_model::filesystem::read_text(&p);
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            // `#[cfg(test)]` 之后不扫描（文件尾部的单测模块）。
            let body = text.split("#[cfg(test)]").next().unwrap_or(&text);
            for (i, line) in body.lines().enumerate() {
                let t = line.trim();
                if t.starts_with("//") {
                    continue;
                }
                if FORBIDDEN.iter().any(|f| t.contains(f)) {
                    out.push((rel.clone(), i + 1, t.to_string()));
                }
            }
        }
    }
}

#[test]
fn no_hardcoded_register_classes_in_host_pipeline() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut hits = Vec::new();
    scan_dir(&root, &root, &mut hits);

    let violations: Vec<_> = hits
        .iter()
        .map(|(file, line, text)| format!("{file}:{line}: {text}"))
        .collect();
    assert!(
        violations.is_empty(),
        "宿主生产代码出现写死的寄存器类（请改为 TargetRegInfo::addr_class/\
         value_gpr_class/value_fpr_class/slot_bytes/vector_tiers/class_for_type \
         或 LowerCtx 同名字段）：\n{}",
        violations.join("\n")
    );
}
