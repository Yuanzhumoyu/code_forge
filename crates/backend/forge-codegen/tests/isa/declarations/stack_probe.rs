forge_dsl::isa_from_file!("tests/isa/probe16.toml", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/probe_split.toml",
    name = "split",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/probe_alias.toml",
    name = "alias",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/probe_inline16.toml",
    name = "inline16",
    spec_tests = false
);
