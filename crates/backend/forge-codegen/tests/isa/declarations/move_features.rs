forge_dsl::isa_from_file!(
    "tests/isa/move_features16.toml",
    name = "narrow",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/move_memory32.toml",
    name = "memory",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/move_sparse16.toml",
    name = "sparse",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/move_domains16.toml",
    name = "domains",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/move_domains16_be.toml",
    name = "domains_be",
    spec_tests = false
);
