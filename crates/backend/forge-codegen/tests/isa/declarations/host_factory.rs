forge_dsl::isa_from_file!(
    "tests/isa/demo16.toml",
    name = "external_host_factory",
    spec_tests = false,
    host_abi = "crate::reference",
    runtime_symbols = "crate::runtime"
);
