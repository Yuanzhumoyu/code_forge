//! 能力投影必须覆盖整个参数域；未选中的错误声明同样要拒绝。
use super::{parse_and_validate, parse_and_validate_opts, validate::ValidateOpts};

fn rv() -> String {
    crate::dsl::test_spec_source("riscv64.toml")
}
const DISPATCH: &str = "int_widths_variant = { param = \"xlen\", by = { \"32\" = [8, 16, 32], \"64\" = [8, 16, 32, 64] } }";

#[test]
fn computation_capabilities_follow_explicit_variant() {
    for (param, expected) in [
        (None, &[8, 16, 32, 64][..]),
        (Some(32), &[8, 16, 32][..]),
        (Some(64), &[8, 16, 32, 64][..]),
    ] {
        let opts = ValidateOpts {
            params: param.map(|v| ("xlen".into(), v)).into_iter().collect(),
            ..ValidateOpts::default()
        };
        let model = parse_and_validate_opts(&rv(), &opts).unwrap();
        assert_eq!(model.machine.unwrap().int_widths, expected);
    }
}

#[test]
fn invalid_capability_dispatch_is_rejected_even_when_not_selected() {
    assert!(rv().contains(DISPATCH));
    for (replacement, expected) in [
        (
            "int_widths_variant = { param = \"unknown\", by = { \"32\" = [32], \"64\" = [64] } }",
            "未声明的参数",
        ),
        (
            "int_widths_variant = { param = \"xlen\", by = { \"64\" = [64] } }",
            "恰好覆盖",
        ),
        (
            "int_widths_variant = { param = \"xlen\", by = { \"32\" = [32], \"64\" = [64], \"128\" = [128] } }",
            "恰好覆盖",
        ),
        (
            "int_widths_variant = { param = \"xlen\", by = { \"32\" = [0, 32], \"64\" = [64] } }",
            "nonzero",
        ),
        (
            "int_widths_variant = { param = \"xlen\", by = { \"32\" = [32, 16], \"64\" = [64] } }",
            "strictly ascending",
        ),
        (
            "int_widths_variant = { param = \"xlen\", by = { \"32\" = [32, 32], \"64\" = [64] } }",
            "strictly ascending",
        ),
    ] {
        let source = rv().replace(DISPATCH, replacement);
        for params in [None, Some(64)] {
            let opts = ValidateOpts {
                params: params.map(|v| ("xlen".into(), v)).into_iter().collect(),
                ..ValidateOpts::default()
            };
            let error = parse_and_validate_opts(&source, &opts)
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
    }
}

#[test]
fn omitted_or_empty_widths_remain_assembly_only() {
    let base = rv().replace(DISPATCH, "");
    for declaration in ["", "int_widths = []"] {
        let source = base.replace("int_widths = [8, 16, 32, 64]", declaration);
        assert!(
            parse_and_validate(&source)
                .unwrap()
                .machine
                .unwrap()
                .int_widths
                .is_empty()
        );
    }
}

#[test]
fn root_defaults_select_variants_and_explicit_parameters_override_them() {
    let source = rv();
    let source = source.replace(
        "variant_defaults = { xlen = 64 }",
        "variant_defaults = { xlen = 32 }",
    );
    assert_eq!(
        parse_and_validate(&source)
            .unwrap()
            .machine
            .unwrap()
            .int_widths,
        [8, 16, 32]
    );
    let opts = ValidateOpts {
        params: [("xlen".into(), 64)].into(),
        ..ValidateOpts::default()
    };
    assert_eq!(
        parse_and_validate_opts(&source, &opts)
            .unwrap()
            .machine
            .unwrap()
            .int_widths,
        [8, 16, 32, 64]
    );
    for defaults in ["{ xlen = 128 }", "{ unknown = 32 }"] {
        let invalid = source.replace(
            "variant_defaults = { xlen = 32 }",
            &format!("variant_defaults = {defaults}"),
        );
        assert!(
            parse_and_validate_opts(&invalid, &opts)
                .unwrap_err()
                .to_string()
                .contains("variant_defaults")
        );
    }
}

#[test]
fn rv32_has_native_register_storage_and_frame_widths() {
    use super::model::RegClass;
    let model = parse_and_validate(&super::test_spec_source("riscv32.toml")).unwrap();
    assert_eq!(model.main_gpr_class().unwrap(), RegClass::GPR(32));
    assert!(!model.reg.contains_key(&RegClass::GPR(64)));
    assert_eq!(model.stack.as_ref().unwrap().slot, Some(4));
    assert_eq!(model.spill["gpr"].class, RegClass::GPR(32));
    assert_eq!(model.spill["gpr"].store, "SW {0}, X8, {1}");
    let names: Vec<_> = model.instructions.iter().map(|i| i.name.as_str()).collect();
    for unavailable in ["LD", "SD", "ADDW", "FMV_D_X", "FMV_X_D", "AMOADD_D"] {
        assert!(!names.contains(&unavailable), "RV32 不得提供 {unavailable}");
    }
    assert!(
        names.contains(&"FSD"),
        "FLEN 与 XLEN 分开，双精度保存仍为八字节"
    );
}
