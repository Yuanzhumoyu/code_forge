use super::*;

#[test]
fn actual_source_and_golden_producers_require_complete_evidence() {
    let dir = directory();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let model = root().join("crates/foundation/forge-test-model");
    std::fs::write(dir.join("Cargo.toml"), format!(
        "[package]\nname=\"guard-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nforge-test-model={{path={}}}\nsha2=\"=0.10.9\"\n",
        serde_json::to_string(&model.to_string_lossy()).unwrap(),
    )).unwrap();
    let source = include_str!("guards_fixture.rs");
    std::fs::write(
        dir.join("src/lib.rs"),
        format!(
            "#[path = {}] mod provenance;\n#[path = {}] mod golden;\n{}",
            serde_json::to_string(
                &root()
                    .join("crates/tools/forge-tests/src/asm/provenance.rs")
                    .to_string_lossy()
            )
            .unwrap(),
            serde_json::to_string(
                &root()
                    .join("crates/backend/forge-codegen/tests/common/golden_fixture.rs")
                    .to_string_lossy()
            )
            .unwrap(),
            source,
        ),
    )
    .unwrap();
    let mut scenarios = Vec::new();
    for (filter, level, status, outcome, child_exit) in [
        ("source_present", "checked_matrices", "passed", "checked", 0),
        (
            "source_absent",
            "checked_matrices",
            "failed",
            "unavailable",
            0,
        ),
        (
            "source_empty",
            "checked_matrices",
            "failed",
            "unavailable",
            0,
        ),
        (
            "source_root_file",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_unlisted",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_missing",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_same_length_change",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_count_change",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_duplicate",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_path_escape",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "source_invalid_doc",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "scan_missing_directory",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "scan_invalid_text",
            "checked_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "scan_optional_missing",
            "checked_matrices",
            "passed",
            "checked",
            0,
        ),
        (
            "golden_matches",
            "compiled_matrices",
            "passed",
            "compiled",
            0,
        ),
        (
            "golden_differs",
            "compiled_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "golden_duplicate",
            "compiled_matrices",
            "failed",
            "failed",
            101,
        ),
        (
            "golden_updated",
            "compiled_matrices",
            "failed",
            "unavailable",
            0,
        ),
        (
            "source_present",
            "compiled_matrices",
            "failed",
            "checked",
            0,
        ),
        ("source_present", "matrices", "failed", "checked", 0),
    ] {
        let mut step = json!({
            "id":filter,"description":"actual guard producer","groups":["all"],
            "kind":"test","min_tests":1,
            "command":["cargo","test","--offline","-j","2","--manifest-path",dir.join("Cargo.toml"),"--target-dir",dir.join("build"),"--lib",filter,"--","--exact"],
        });
        step[level] = json!([filter]);
        let (code, report) = run(plan(json!([step])), &[]);
        assert_eq!(code, i32::from(status != "passed"), "{report}");
        let step = &report["steps"][0];
        assert_eq!(step["status"], status, "{report}");
        assert_eq!(step["exit_code"], child_exit, "{report}");
        assert_eq!(
            step["matrices"][0]["report"]["cases"][0]["outcome"]["status"], outcome,
            "{report}"
        );
        if outcome == "unavailable" {
            assert_eq!(step["tests"]["passed"], 1);
            assert_eq!(step["tests"]["failed"], 0);
            assert!(!step["omissions"].as_array().unwrap().is_empty());
        }
        scenarios.push(json!({"test":filter,"requirement":level,"report":report,"gate_exit":code}));
    }
    let evidence = dir.join("guard-scenarios.json");
    std::fs::write(&evidence, serde_json::to_string_pretty(&scenarios).unwrap()).unwrap();
    eprintln!("GUARD-FIXTURE-EVIDENCE={}", evidence.display());
}
