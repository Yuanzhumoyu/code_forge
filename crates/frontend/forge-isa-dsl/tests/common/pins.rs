//! DSL 集成测试共享同一快照读取器；值仍由工作区的 pins.txt 唯一定义。
pub fn read_pins() -> std::collections::BTreeMap<String, String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/tools/forge-tests/asm/ratchet/pins.txt");
    forge_test_model::filesystem::read_text(path)
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect()
}
