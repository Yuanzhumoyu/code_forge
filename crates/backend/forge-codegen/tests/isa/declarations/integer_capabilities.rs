forge_dsl::isa_from_file!(
    "../../../examples/isa-host-demo/isa/toy16.toml",
    spec_tests = false
);
forge_dsl::isa_from_file!("tests/isa/frame_addr8.toml", spec_tests = false);
forge_dsl::isa_from_file!("tests/isa/frame_addr16.toml", spec_tests = false);
forge_dsl::isa_from_file!("tests/isa/frame_addr32.toml", spec_tests = false);
