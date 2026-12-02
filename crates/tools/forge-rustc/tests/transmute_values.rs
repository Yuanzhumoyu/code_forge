//! 位重解释消费完整对象，独立 LLVM 调用者同时覆盖常量、局部和 intrinsic 入口。
#[path = "common/native_fixture.rs"]
mod native_fixture;

#[test]
fn complete_transmute_objects_match_llvm_at_o0_and_o2() {
    for opt in [0, 2] {
        let (directory, output) = native_fixture::execute(
            "transmute-values",
            "transmute_values.rs",
            "transmute_values_driver.rs",
            opt,
        );
        assert_eq!(
            output.trim(),
            "transmute_checks=28 all_transmute_controls_ok=true"
        );
        println!("{}", directory.display());
    }
}
