//! 插件夹具：版本化字节流跨 cdylib，不共享宿主 Rust 类型布局。
//! 使用真实 x86 谱；后端名 demoplugin 与宿主内置后端区分。

// 直接使用现行谱，避免复制的定义漏掉破坏性 DSL 迁移；后端名仍独立于宿主目录。
#[cfg(not(any(feature = "resource-tests", feature = "compatibility-tests")))]
forge_dsl::isa_from_file!("../../../../../../isa/x86.toml", name = "demoplugin");

#[cfg(all(feature = "resource-tests", not(feature = "compatibility-tests")))]
mod native {
    forge_dsl::isa_from_file!("../../../../../../isa/x86.toml", name = "demoplugin");
}

#[cfg(all(feature = "resource-tests", not(feature = "compatibility-tests")))]
#[path = "resource_gate.rs"]
mod demoplugin;

#[cfg(not(feature = "compatibility-tests"))]
forge_codegen::export_isa_plugin!(demoplugin, targets = ["demoplugin64"]);

// 兼容性夹具直接使用发行机器，不再额外生成和编译一份相同 ISA。
#[cfg(feature = "compatibility-tests")]
mod compatplugin {
    include!(concat!(env!("OUT_DIR"), "/compatibility_target.rs"));
}
#[cfg(feature = "compatibility-tests")]
forge_codegen::export_isa_plugin!(compatplugin, targets = ["compatplugin"]);
