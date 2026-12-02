forge_dsl::isa_from_file!("tests/isa/mixed_fixed.toml", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/mixed_fixed_outside.toml",
    name = "outside",
    spec_tests = false
);
forge_dsl::isa_from_file!("tests/isa/mixed_fixed_alias.toml", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/mixed_fixed_alias_outside.toml",
    spec_tests = false
);
