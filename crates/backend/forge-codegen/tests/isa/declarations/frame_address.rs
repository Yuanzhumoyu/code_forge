forge_dsl::isa_from_file!("tests/isa/frame_addr8.toml", spec_tests = false);
forge_dsl::isa_from_file!("tests/isa/frame_addr16.toml", spec_tests = false);
forge_dsl::isa_from_file!("tests/isa/frame_addr32.toml", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/frame_addr_unsigned16.toml",
    name = "frame_addr_unsigned16",
    spec_tests = false
);
forge_dsl::isa_from_file!(
    "tests/isa/frame_addr_aliases.toml",
    name = "aliases",
    spec_tests = false
);
