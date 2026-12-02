forge_dsl::isa_from_file!("tests/isa/sequence100.toml", spec_tests = false);
forge_dsl::isa_from_file!(
    "tests/isa/sequence100.toml",
    name = "sequence100_bytes",
    parts = ["encode"],
    spec_tests = false
);
forge_dsl::isa_from_file!("tests/isa/sequence_vlen.toml", spec_tests = false);
