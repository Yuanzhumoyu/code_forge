use forge_test_model::{Outcome, report_test};
use std::path::PathBuf;

fn root() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "forge-source-fixture-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}
fn row(path: &str) -> String {
    // 独立 Python hashlib 计算的 "abc\n" 摘要；生产者不能用自己的摘要更新期望。
    format!(
        "| `{path}` | origin | fixed | MIT | 4 | 1 | `edeaaff3f1774ad2888673770c6d64097e391bc362d7d6fb34982ddf0efd18cb` | whole |\n"
    )
}
fn fixture() -> PathBuf {
    let root = root();
    std::fs::create_dir_all(root.join("parse/nested")).unwrap();
    std::fs::write(root.join("parse/nested/entry.s"), b"abc\n").unwrap();
    std::fs::write(root.join("PROVENANCE.md"), row("parse/nested/entry.s")).unwrap();
    root
}
#[test]
fn source_present() {
    report_test("source_present", || provenance::verify(&fixture()));
}
#[test]
fn source_absent() {
    report_test("source_absent", || provenance::verify(&root()));
}
#[test]
fn source_empty() {
    report_test("source_empty", || {
        let root = root();
        std::fs::create_dir(root.join("parse")).unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_root_file() {
    report_test("source_root_file", || {
        let root = root();
        std::fs::write(root.join("parse"), "not a directory").unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_unlisted() {
    report_test("source_unlisted", || {
        let root = fixture();
        std::fs::write(root.join("parse/extra.s"), "abc\n").unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_missing() {
    report_test("source_missing", || {
        let root = fixture();
        std::fs::write(
            root.join("PROVENANCE.md"),
            row("parse/nested/entry.s") + &row("parse/missing.s"),
        )
        .unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_same_length_change() {
    report_test("source_same_length_change", || {
        let root = fixture();
        std::fs::write(root.join("parse/nested/entry.s"), "abd\n").unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_count_change() {
    report_test("source_count_change", || {
        let root = fixture();
        std::fs::write(root.join("parse/nested/entry.s"), "abc\nextra\n").unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_duplicate() {
    report_test("source_duplicate", || {
        let root = fixture();
        std::fs::write(
            root.join("PROVENANCE.md"),
            row("parse/nested/entry.s").repeat(2),
        )
        .unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_path_escape() {
    report_test("source_path_escape", || {
        let root = fixture();
        std::fs::write(root.join("PROVENANCE.md"), row("parse/../escape.s")).unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn source_invalid_doc() {
    report_test("source_invalid_doc", || {
        let root = fixture();
        std::fs::write(root.join("PROVENANCE.md"), [0xff, 0xfe]).unwrap();
        provenance::verify(&root)
    });
}
#[test]
fn scan_missing_directory() {
    report_test("scan_missing_directory", || {
        forge_test_model::filesystem::read_dir(&root().join("missing")).count();
        Outcome::Checked
    });
}
#[test]
fn scan_invalid_text() {
    report_test("scan_invalid_text", || {
        let path = root().join("invalid.rs");
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        forge_test_model::filesystem::read_text(path);
        Outcome::Checked
    });
}
#[test]
fn scan_optional_missing() {
    report_test("scan_optional_missing", || {
        assert!(forge_test_model::filesystem::optional_text(&root().join("absent.rs")).is_none());
        Outcome::Checked
    });
}
fn golden_input() -> (PathBuf, std::collections::BTreeMap<String, String>) {
    let path = root().join("golden.txt");
    std::fs::write(&path, "entry\tc3\n").unwrap();
    (
        path,
        std::collections::BTreeMap::from([("entry".into(), "c3".into())]),
    )
}
#[test]
fn golden_matches() {
    report_test("golden_matches", || {
        let (path, actual) = golden_input();
        golden::verify(&path, &actual, false)
    });
}
#[test]
fn golden_differs() {
    report_test("golden_differs", || {
        let (path, actual) = golden_input();
        std::fs::write(&path, "entry\t90\n").unwrap();
        golden::verify(&path, &actual, false)
    });
}
#[test]
fn golden_duplicate() {
    report_test("golden_duplicate", || {
        let (path, actual) = golden_input();
        std::fs::write(&path, "entry\tc3\nentry\tc3\n").unwrap();
        golden::verify(&path, &actual, false)
    });
}
#[test]
fn golden_updated() {
    report_test("golden_updated", || {
        let (path, actual) = golden_input();
        std::fs::write(&path, "entry\t90\n").unwrap();
        let outcome = golden::verify(&path, &actual, true);
        assert!(
            std::fs::read_to_string(path)
                .unwrap()
                .ends_with("entry\tc3\n")
        );
        outcome
    });
}
