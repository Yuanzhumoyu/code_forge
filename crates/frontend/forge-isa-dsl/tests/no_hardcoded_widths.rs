//! 反回潮守卫：**生成期代码不得再出现写死的寄存器类**。
//!
//! 背景（2026-09-12 去「寄存器宽度写死」）：DSL 语法层支持任意寄存器宽度，但
//! 生成期曾把主 GPR 组锚定 `GPR(8).or(GPR(4))`、地址类/值池/槽宽/帧开销内置
//! 8 字节缺省——只声明 1 字节寄存器组的 ISA 会静默退化（空名字表、构造不存在
//! 的类）。修完后用本守卫防止回潮：`src/dsl/**`（除单测 `tests.rs`）里出现
//! 写死类字面量即失败。
//!
//! 白名单机制：允许的行必须**逐条列出**（文件后缀 + 该行 trim 后内容），且每条
//! 白名单必须真的被命中一次（防白名单腐烂——改了代码却不删条目会立刻报错）。
//! 文件内 `#[cfg(test)]` 之后的内容不扫描（单测里的 `GPR(8)` 是测试数据）。

/// 禁止在生成期代码里出现的写死类（这些宽度必须来自 `[meta]`/`[reg.*]` 元数据
/// 或 `IsaModel` 的派生方法）。
///
/// **已知覆盖边界**：本守卫只匹配**类字面量**；裸数字宽度（如栈槽步长 `8`、
/// 帧开销 `16`）不在匹配范围内——槽单位来自 `[machine.stack].slot`，
/// 保存区域由物理视图与模板布局并由执行测试守护（见
/// `docs/reference/isa-dsl.md` 的「宽度元数据」节）。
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

/// 白名单：(文件后缀, 该行 trim 后的内容, 理由)。
#[allow(clippy::type_complexity)]
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "meta_reg.rs",
        "return Ok(RegClass::GPR(32));",
        "`\"gpr\"` 缩写的文档化缺省（RegClass::from_str；显式宽度键才是正路）",
    ),
    (
        "meta_reg.rs",
        "return Ok(RegClass::FPR(32));",
        "`\"fpr\"` 缩写的文档化缺省",
    ),
    (
        "meta_reg.rs",
        "return Ok(RegClass::KReg(64));",
        "`\"kreg\"` 缩写的文档化缺省",
    ),
    (
        "machine.rs",
        "let fpr_main = model.main_fpr_class()?.unwrap_or(RegClass::FPR(64));",
        "无 FPR 组的 ISA（arm64/demo）缺省浮点类 = FPR(8)（历史 `unwrap_or(8)` 语义：\
         它只作 `alloc_xreg` 的浮点目标类，需有浮点指令才可达）",
    ),
];

fn scan_dir(dir: &std::path::Path, out: &mut Vec<(String, usize, String)>) {
    let entries = forge_test_model::filesystem::read_dir(dir);
    for e in entries {
        let p = e.path();
        if forge_test_model::filesystem::is_directory(&e) {
            scan_dir(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            // 单测文件整体豁免（测试数据里的类字面量不是缺陷）。
            if p.file_name().is_some_and(|n| {
                let name = n.to_string_lossy();
                name == "tests.rs" || name.ends_with("_tests.rs")
            }) {
                continue;
            }
            let text = forge_test_model::filesystem::read_text(&p);
            // `#[cfg(test)]` 之后不扫描（文件尾部的单测模块）。
            let body = text.split("#[cfg(test)]").next().unwrap_or(&text);
            for (i, line) in body.lines().enumerate() {
                let t = line.trim();
                if t.starts_with("//") {
                    continue;
                }
                if FORBIDDEN.iter().any(|f| t.contains(f)) {
                    out.push((
                        p.file_name().unwrap().to_string_lossy().to_string(),
                        i + 1,
                        t.to_string(),
                    ));
                }
            }
        }
    }
}

#[test]
fn no_hardcoded_register_classes_in_codegen() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/dsl");
    let mut hits = Vec::new();
    scan_dir(&root, &mut hits);

    let mut used_allow: Vec<usize> = Vec::new();
    let mut violations: Vec<String> = Vec::new();
    for (file, line, text) in &hits {
        match ALLOWED
            .iter()
            .position(|(f, t, _)| file.ends_with(f) && text == t)
        {
            Some(i) => used_allow.push(i),
            None => violations.push(format!("{file}:{line}: {text}")),
        }
    }
    assert!(
        violations.is_empty(),
        "生成期代码出现写死的寄存器类（请改为元数据派生：IsaModel::main_gpr_class/\
         addr_class/value_*_class/slot_bytes，或用生成的 \
         __DEFAULT_GPR_CLASS / __ADDR_CLASS / __SLOT_BYTES 常量）：\n{}",
        violations.join("\n")
    );
    // 白名单腐烂检测：每条必须被命中一次（代码改好后忘了删条目 → 失败）。
    for (i, (f, t, why)) in ALLOWED.iter().enumerate() {
        assert!(
            used_allow.contains(&i),
            "白名单条目已失效（未被命中），请删除：{f} :: `{t}`（理由曾是：{why}）"
        );
    }
}
