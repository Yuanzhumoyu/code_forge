fn main() {
    if std::env::var_os("CARGO_FEATURE_COMPATIBILITY_TESTS").is_some() {
        // 真实运行目标来自 Cargo TARGET，清单决定所用机器，不在测试中复制架构名单。
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../../..");
        let path = root.join("isa/manifest.toml");
        println!("cargo:rerun-if-changed={}", path.display());
        let manifest = forge_isa_dsl::manifest::load(&path).expect("发行清单可读");
        let target = std::env::var("TARGET").expect("Cargo 提供插件编译目标");
        let entries: Vec<_> = manifest
            .isa
            .iter()
            .filter(|entry| {
                entry.has_tm()
                    && entry
                        .targets
                        .iter()
                        .any(|prefix| target.starts_with(prefix))
            })
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "插件编译目标必须在发行清单中唯一匹配：{target}"
        );
        let source = format!(
            "pub type TargetMachine = forge_codegen::{}::TargetMachine;\n",
            entries[0].module
        );
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        forge_isa_dsl::gen_file::write_if_changed(
            &out.join("compatibility_target.rs"),
            source.as_bytes(),
        )
        .expect("写入清单选择的插件机器");
    } else {
        forge_isa_dsl::pregenerate_host(&["src/lib.rs"]).expect("ISA 预生成失败");
    }
}
