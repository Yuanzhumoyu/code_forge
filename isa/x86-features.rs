// x86 后端的进程能力探测。名称使用本后端接受的扩展词汇；公共 JIT 不认识这张表。
// 标准探测同时检查 AVX 所需的 OS 状态保存能力，不能只读 CPUID 的硬件标志。
pub(super) fn detect() -> forge_isa_runtime::TargetFeatures {
    let mut names = Vec::new();
    macro_rules! detect {
        ($($name:tt),* $(,)?) => {
            $(if std::is_x86_feature_detected!($name) { names.push($name); })*
        };
    }
    detect!(
        "sse",
        "sse2",
        "sse3",
        "ssse3",
        "sse4.1",
        "sse4.2",
        "avx",
        "avx2",
        "avx512f",
        "avx512bw",
        "avx512cd",
        "avx512dq",
        "avx512vl",
        "fma",
        "f16c",
        "bmi1",
        "bmi2",
        "lzcnt",
        "popcnt",
        "aes",
        "pclmulqdq",
        "rdrand",
        "rdseed",
    );
    forge_isa_runtime::TargetFeatures::from_names(names).expect("valid x86 feature names")
}

/// x86 后端在当前宿主允许的宽向量字节上界（16 = SSE2、32 = AVX、64 = AVX-512F）。
///
/// `FORGE_ASSUME_AVX512=1` 仅供生成期测试在无 AVX-512F 硬件的宿主上验证 EVEX 编码与收参分派；
/// 真执行 EVEX 的测试仍须经由 `HostAbi::missing_features(["avx512f"])` 校验硬件能力。
pub(super) fn wide_vector_limit() -> u16 {
    if std::env::var_os("FORGE_ASSUME_AVX512").is_some()
        || std::is_x86_feature_detected!("avx512f")
    {
        64
    } else if std::is_x86_feature_detected!("avx") {
        32
    } else {
        16
    }
}
