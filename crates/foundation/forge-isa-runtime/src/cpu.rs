//! 通用宿主运行环境辅助：不包含任何具体 ISA 白名单或硬件特性硬编码。
//!
//! 具体 ISA 的 CPU 特性探测由各后端在 `isa/manifest.toml` 的 `host_abi.features`
//! 工厂中独立声明并通过 `TargetFeatures` 交付。

/// 主机架构名（直接取 Rust 目标常量 `std::env::consts::ARCH`，无手写白名单）。
pub fn host_arch_name() -> &'static str {
    std::env::consts::ARCH
}

/// 返回给定目标在当前生成环境中允许的宽向量字节上限（纯数据参数，不探测宿主特性）。
pub fn default_wide_vector_limit(tiers: &[u16]) -> u16 {
    tiers.iter().copied().max().unwrap_or(16)
}

#[cfg(test)]
mod host_arch_tests {
    #[test]
    fn host_arch_name_matches_cfg() {
        let name = super::host_arch_name();
        assert_eq!(name, std::env::consts::ARCH);
    }

    /// 静态守卫：`forge-isa-runtime` 生产源码不得包含具体硬件特性探测硬编码。
    #[test]
    fn runtime_is_isa_neutral() {
        let src = include_str!("cpu.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        for forbidden in ["is_x86_feature_detected", "avx512", "AVX512", "avx2"] {
            assert!(
                !prod.contains(forbidden),
                "forge-isa-runtime/src/cpu.rs production code must not hardcode `{forbidden}`"
            );
        }
    }
}
