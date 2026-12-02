// 功能名来自 ISA 的 requires 声明；实际执行资格由本进程所在 CPU/OS 提供。
pub(super) fn detect() -> forge_isa_runtime::TargetFeatures {
    let mut names = Vec::new();
    if std::arch::is_aarch64_feature_detected!("lse") {
        names.push("lse");
    }
    if std::arch::is_aarch64_feature_detected!("dit") {
        names.push("dit");
    }
    if std::arch::is_aarch64_feature_detected!("sb") {
        names.push("sb");
    }
    forge_isa_runtime::TargetFeatures::from_names(names).expect("valid arm64 feature names")
}
