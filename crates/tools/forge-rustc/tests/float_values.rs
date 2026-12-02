#![cfg(windows)]
#[path = "common/numeric_values.rs"]
mod numeric_values;

#[test]
fn numeric_conversions_match_independent_llvm_observer() {
    numeric_values::run_fixture(
        "float-values",
        include_str!("float_values/library.rs"),
        include_str!("float_values/probe.rs"),
    );
}
