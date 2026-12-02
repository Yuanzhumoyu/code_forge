use super::*;

#[test]
fn independent_records_preserve_outcomes_and_open_names() {
    let line = concat!(
        "FORGE-TEST-EVENT ",
        r#"{"version":1,"matrix":"vendor16/big-endian","cases":[
        {"name":"exec","outcome":{"status":"executed"}},
        {"name":"build","outcome":{"status":"compiled"}},
        {"name":"feature","outcome":{"status":"unsupported","reason":"wide float"}},
        {"name":"tool","outcome":{"status":"unavailable","reason":"missing emulator"}},
        {"name":"wrong","outcome":{"status":"failed","reason":"wrong return"}},
        {"name":"source","outcome":{"status":"checked"}}]}"#
    );
    let report = MatrixReport::from_event_line(line).unwrap().unwrap();
    assert_eq!(
        report.counts(),
        Counts {
            executed: 1,
            compiled: 1,
            checked: 1,
            unsupported: 1,
            unavailable: 1,
            failed: 1
        }
    );
    let again = MatrixReport::from_event_line(&report.event_line().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        again.cases[3].outcome,
        Outcome::Unavailable {
            reason: "missing emulator".into()
        }
    );
}

#[test]
fn malformed_or_incomplete_evidence_is_rejected() {
    for json in [
        r#"{"version":2,"matrix":"x","cases":[]}"#,
        r#"{"version":1,"matrix":"x","cases":[]}"#,
        r#"{"version":1,"matrix":"x","cases":[{"name":"a","outcome":{"status":"unavailable","reason":""}}]}"#,
        r#"{"version":1,"matrix":"x","cases":[{"name":"a","outcome":{"status":"executed"}},{"name":"a","outcome":{"status":"compiled"}}]}"#,
        r#"{"version":1,"matrix":"x","cases":[{"name":"a","outcome":{"status":"pass"}}]}"#,
        "{truncated",
    ] {
        assert!(MatrixReport::from_event_line(&format!("{EVENT_PREFIX}{json}")).is_err());
    }
    assert!(
        MatrixReport::from_event_line("ordinary output")
            .unwrap()
            .is_none()
    );
}
