//! 发行谱测试共用生成器的组合入口，不另维护后端名单或 include 实现。

use std::path::{Path, PathBuf};

pub fn shipped_specs() -> Vec<(PathBuf, forge_isa_dsl::loader::LoadedSpec)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut specs = Vec::new();
    for entry in forge_test_model::filesystem::read_dir(&root.join("isa")) {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "toml") {
            continue;
        }
        let source = forge_test_model::filesystem::read_text(&path);
        let table: toml::Table = toml::from_str(&source)
            .unwrap_or_else(|error| panic!("解析 {} 失败：{error}", path.display()));
        // 根谱声明目标名字；共享片段有 meta 表，但不独立声明目标名字。
        if table
            .get("meta")
            .and_then(|meta| meta.get("name"))
            .is_none()
        {
            continue;
        }
        let spec = forge_isa_dsl::loader::LoadedSpec::load(&path)
            .unwrap_or_else(|error| panic!("加载 {} 失败：{error}", path.display()));
        specs.push((path, spec));
    }
    assert!(!specs.is_empty(), "isa/ 下没有发行根谱：守卫形同虚设");
    specs
}
