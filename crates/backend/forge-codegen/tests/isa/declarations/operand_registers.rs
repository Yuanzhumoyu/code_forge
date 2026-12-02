mod narrow {
    forge_dsl::isa_from_file!(
        "tests/isa/operand_registers.toml",
        parts = ["encode", "decode", "asm"],
        spec_tests = true
    );
}

mod mixed {
    forge_dsl::isa_from_file!(
        "tests/isa/operand_registers_mixed.toml",
        parts = ["encode", "decode", "asm"],
        spec_tests = true
    );
}
