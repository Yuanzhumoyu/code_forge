//! 客体只加载驱动已构建并核对身份的真实插件，共用宿主的全部调用契约。
#[path = "../../crates/tools/forge-plugin/tests/common/plugin_compatibility.rs"]
mod compatibility;

#[test]
fn independent_feature_and_compiler_build_preserves_protocol_and_execution() {
    // 路径由映像驱动显式提供，不能静默复用宿主动态库或跳过客体执行。
    let path = std::env::var_os("FORGE_PLUGIN_COMPAT_LIBRARY")
        .expect("客体驱动必须提供已核对的插件路径");
    compatibility::verify(std::path::Path::new(&path));
}
