forge_dsl::isa_from_file!("tests/isa/frame_operands.toml", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/frame_operands_outside.toml",
    name = "outside",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/frame_operands_no_chain.toml",
    name = "no_chain",
    spec_tests = false
);
