forge_dsl::isa_from_file!(
    "tests/isa/prefix_rex2.toml",
    name = "rex2_only",
    spec_tests = true
);
forge_dsl::isa_from_file!(
    "tests/isa/prefix_contract.toml",
    name = "target",
    spec_tests = true
);
