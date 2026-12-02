forge_dsl::isa_from_file!(
    "tests/isa/frame_features16.toml",
    name = "narrow",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/frame_features32.toml",
    name = "wide",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/compile_features16.toml",
    name = "compiled",
    spec_tests = false
);
