forge_dsl::isa_from_file!(
    "tests/isa/register_views.toml",
    name = "external_views",
    spec_tests = false
);
forge_dsl::isa_from_file!("tests/isa/demo8.toml", name = "narrow8", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/demo16.toml",
    name = "narrow16",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/register_capacity16.toml",
    name = "capacity16",
    spec_tests = false
);
