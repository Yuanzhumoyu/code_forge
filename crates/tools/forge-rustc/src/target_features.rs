//! rustc ABI 的基础特性属于目标契约，不由宿主 CPU 或指针宽度推断。
use rustc_target::spec::{Arch, Target};
use std::collections::BTreeSet;

pub(crate) fn abi_baseline(target: &Target) -> BTreeSet<&'static str> {
    let mut features: BTreeSet<_> = target
        .abi_required_features()
        .required
        .iter()
        .copied()
        .collect();
    // rustc 的约束使用 Rust 特性名。AArch64 的 neon 与内部 fp-armv8 共同决定
    // 浮点 ABI；官方 LLVM 适配器也将这两个名字一并交付，不能只报告可见 cfg。
    if matches!(target.arch, Arch::AArch64 | Arch::Arm64EC) && features.contains("neon") {
        features.insert("fp-armv8");
    }
    // 保留已交付 x86-64 硬浮点基线的状态保存能力；软浮点不继承这组特性。
    if target.arch == Arch::X86_64 && features.contains("sse2") {
        features.insert("fxsr");
    }
    features
}
