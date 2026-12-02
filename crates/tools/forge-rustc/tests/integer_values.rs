#![cfg(windows)]
#[path = "common/numeric_values.rs"]
mod numeric_values;

#[test]
fn integer_values_keep_source_width_and_independent_shift_counts() {
    numeric_values::run_fixture(
        "integer-values",
        include_str!("integer_values/library.rs"),
        include_str!("integer_values/probe.rs"),
    );
}
