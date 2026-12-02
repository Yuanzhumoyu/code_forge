const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/prefix_contract.toml");

#[test]
fn prefix_declarations_reject_ambiguous_state_and_ranges() {
    for (old, new, reason) in [
        ("0xA3..=0xA4", "0xA2..=0xA4", "overlapping prefix byte"),
        ("0xB0..0xC0", "0xB0..0xBF", "aligned 16-byte range"),
        ("0xB0..0xC0", "0xB0..0xBF..0xC0", "invalid prefix range"),
        ("0xA3..=0xA4", "0xFF..=0x100", "invalid prefix range"),
        ("[\"opsize24\"]", "[\"opsize16\"]", "ambiguous encoding"),
        (
            "[\"opsize24\"]",
            "[\"opsize24\", \"opsize24\"]",
            "duplicate prefix effect",
        ),
        (
            "[\"opsize24\"]",
            "[\"opsize24\", \"addr24\"]",
            "conflicting state-changing",
        ),
    ] {
        let changed = SPEC.replace(old, new);
        assert_ne!(changed, SPEC, "{old}");
        let err = forge_isa_dsl::expand_str(&changed, "target", std::path::Path::new("probe.toml"))
            .unwrap_err()
            .to_string();
        assert!(err.contains(reason), "{reason}: {err}");
    }
}
