//! LLVM 调用者通过对象边界观察 Forge 降低的通用 FMA intrinsic。
//! 运行时输入与独立 mul_add 期望验证 O0/O2，防止调用被常量折叠。
#![cfg(windows)]
#[path = "common/numeric_values.rs"]
mod numeric_values;

#[test]
fn fma_intrinsics_match_independent_llvm_observer() {
    numeric_values::run_fixture(
        "rust-float-fma",
        include_str!("float_fma/library.rs"),
        include_str!("float_fma/probe.rs"),
    );
}
