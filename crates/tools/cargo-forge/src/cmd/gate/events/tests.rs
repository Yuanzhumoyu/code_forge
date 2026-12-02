use super::*;
fn collect(lines: &[&str]) -> anyhow::Result<Events> {
    let mut events = Events::default();
    for line in lines {
        events.line(line)?;
    }
    Ok(events)
}
const START: &str = r#"{"type":"suite","event":"started","test_count":1}"#;
const TEST: &str = r#"{"type":"test","event":"started","name":"real"}"#;
const PASS: &str = r#"{"type":"test","event":"ok","name":"real"}"#;
const END: &str = r#"{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":0,"measured":0,"filtered_out":9}"#;
#[test]
fn multiple_complete_suites_count_only_actual_tests() {
    let events = collect(&[
        START,
        TEST,
        r#"{"type":"test","event":"timeout","name":"real"}"#,
        PASS,
        END,
        START,
        TEST,
        PASS,
        END,
    ])
    .unwrap();
    events.finish(2).unwrap();
    assert_eq!(
        (
            events.counts.passed,
            events.counts.suites,
            events.counts.filtered
        ),
        (2, 2, 18)
    );
    assert!(events.finish(3).is_err());
}
#[test]
fn incomplete_duplicate_and_forged_summaries_fail() {
    for lines in [
        vec![END],
        vec![START, PASS, END],
        vec![START, TEST, PASS, PASS],
        vec![START, START],
        vec![START, TEST, END],
        vec![START, TEST, PASS, "{invalid}"],
        vec![START, r#"{"type":"test","event":"timeout","name":"real"}"#],
    ] {
        assert!(collect(&lines).is_err());
    }
    assert!(collect(&[START, TEST, PASS]).unwrap().finish(1).is_err());
    assert!(
        collect(&["test result: ok. 99 passed"])
            .unwrap()
            .finish(1)
            .is_err()
    );
}
#[test]
fn zero_execution_and_ignored_tests_do_not_satisfy_minimum() {
    let events = collect(&[START, r#"{"type":"test","event":"ignored","name":"missing"}"#,
        r#"{"type":"suite","event":"ok","passed":0,"failed":0,"ignored":1,"measured":0,"filtered_out":0}"#]).unwrap();
    assert!(events.finish(1).is_err());
    assert_eq!(events.counts.ignored, 1);
    assert_eq!(events.omissions, ["ignored: missing: 未声明原因"]);
}
#[test]
fn captured_early_returns_are_retained_as_omissions() {
    let events = collect(&[START, TEST,
        r#"{"type":"test","event":"ok","name":"real","stdout":"normal\nSKIP oracle: missing tool\nASM-EXEC-SKIP mcu16\nASM-CORPUS-MISSING old guard\n"}"#, END]).unwrap();
    assert_eq!(events.omissions.len(), 3);
    assert!(events.omissions[0].contains("missing tool"));
}

#[test]
fn matrix_execution_cannot_be_replaced_by_outer_success_or_compilation() {
    use serde_json::json;
    for (status, has_execution, no_failures, omitted) in [
        ("executed", true, true, false),
        ("compiled", false, true, false),
        ("checked", false, true, false),
        ("unavailable", false, true, true),
        ("unsupported", false, true, true),
        ("failed", false, false, false),
    ] {
        let outcome = if matches!(status, "executed" | "compiled" | "checked") {
            json!({"status":status})
        } else {
            json!({"status":status,"reason":"independent fixture"})
        };
        let report =
            json!({"version":1,"matrix":"mcu24","cases":[{"name":"case","outcome":outcome}]});
        let result = json!({"type":"test","event":"ok","name":"real","stdout":format!("FORGE-TEST-EVENT {report}\n")}).to_string();
        let events = collect(&[START, TEST, &result, END]).unwrap();
        assert_eq!(events.finish(1).is_ok(), no_failures, "{status}");
        assert_eq!(
            events.require_matrices(&["mcu24".into()]).is_ok(),
            has_execution,
            "{status}"
        );
        assert_eq!(!events.omissions.is_empty(), omitted, "{status}");
        assert_eq!(events.matrices.len(), 1);
        assert!(events.require_matrices(&["missing".into()]).is_err());
    }
    let events = collect(&[START, TEST, PASS, END]).unwrap();
    assert!(events.require_matrices(&["mcu24".into()]).is_err());
}

#[test]
fn duplicate_and_broken_matrix_reports_are_rejected() {
    use serde_json::json;
    let record = r#"FORGE-TEST-EVENT {"version":1,"matrix":"m","cases":[{"name":"a","outcome":{"status":"executed"}}]}"#;
    for output in [
        format!("{record}\n{record}\n"),
        "FORGE-TEST-EVENT {broken}".into(),
    ] {
        let result = json!({"type":"test","event":"ok","name":"real","stdout":output}).to_string();
        assert!(collect(&[START, TEST, &result, END]).is_err());
    }
}

#[test]
fn compiled_requirements_preserve_every_case_and_the_evidence_level() {
    use serde_json::json;
    for statuses in [
        vec!["compiled"],
        vec!["compiled", "compiled"],
        vec!["executed"],
        vec!["checked"],
        vec!["compiled", "executed"],
        vec!["compiled", "unavailable"],
        vec!["unsupported"],
        vec!["failed"],
    ] {
        let cases: Vec<_> = statuses
            .iter()
            .enumerate()
            .map(|(i, status)| {
                let outcome = if matches!(*status, "compiled" | "executed" | "checked") {
                    json!({"status":status})
                } else {
                    json!({"status":status,"reason":"independent oracle"})
                };
                json!({"name":i.to_string(),"outcome":outcome})
            })
            .collect();
        let report = json!({"version":1,"matrix":"vendor-oracle","cases":cases});
        let result = json!({"type":"test","event":"ok","name":"real","stdout":format!("FORGE-TEST-EVENT {report}\n")}).to_string();
        let events = collect(&[START, TEST, &result, END]).unwrap();
        assert_eq!(
            events
                .require_compiled_matrices(&["vendor-oracle".into()])
                .is_ok(),
            statuses.iter().all(|status| *status == "compiled"),
            "{statuses:?}"
        );
        assert!(
            events
                .require_compiled_matrices(&["missing".into()])
                .is_err()
        );
    }
    let events = collect(&[START, TEST, PASS, END]).unwrap();
    assert!(
        events
            .require_compiled_matrices(&["vendor-oracle".into()])
            .is_err()
    );
}

#[test]
fn checked_requirements_preserve_every_case_without_claiming_compilation_or_execution() {
    use serde_json::json;
    for statuses in [
        vec!["checked"],
        vec!["checked", "checked"],
        vec!["executed"],
        vec!["compiled"],
        vec!["checked", "compiled"],
        vec!["checked", "unavailable"],
        vec!["unsupported"],
        vec!["failed"],
    ] {
        let cases: Vec<_> = statuses
            .iter()
            .enumerate()
            .map(|(index, status)| {
                let outcome = if matches!(*status, "checked" | "compiled" | "executed") {
                    json!({"status":status})
                } else {
                    json!({"status":status,"reason":"fixture"})
                };
                json!({"name":index.to_string(),"outcome":outcome})
            })
            .collect();
        let report = json!({"version":1,"matrix":"vendor-source","cases":cases});
        let result = json!({"type":"test","event":"ok","name":"real","stdout":format!("FORGE-TEST-EVENT {report}\n")}).to_string();
        let events = collect(&[START, TEST, &result, END]).unwrap();
        assert_eq!(
            events
                .require_checked_matrices(&["vendor-source".into()])
                .is_ok(),
            statuses.iter().all(|status| *status == "checked")
        );
        assert!(
            events
                .require_checked_matrices(&["missing".into()])
                .is_err()
        );
        if statuses.iter().all(|status| *status == "checked") {
            assert!(
                events
                    .require_compiled_matrices(&["vendor-source".into()])
                    .is_err()
            );
            assert!(events.require_matrices(&["vendor-source".into()]).is_err());
        }
    }
    assert!(
        collect(&[START, TEST, PASS, END])
            .unwrap()
            .require_checked_matrices(&["vendor-source".into()])
            .is_err()
    );
}

#[test]
fn executed_requirements_reject_any_unexecuted_case() {
    use serde_json::json;
    for status in [
        "executed",
        "compiled",
        "checked",
        "unsupported",
        "unavailable",
        "failed",
    ] {
        let second = if matches!(status, "executed" | "compiled" | "checked") {
            json!({"status": status})
        } else {
            json!({"status": status, "reason": "fixture"})
        };
        let matrix = json!({"version": 1, "matrix": "execution", "cases": [
            {"name": "first", "outcome": {"status": "executed"}},
            {"name": "second", "outcome": second}
        ]});
        let result = json!({"type": "test", "event": "ok", "name": "real",
            "stdout": format!("FORGE-TEST-EVENT {matrix}\n")})
        .to_string();
        let events = collect(&[START, TEST, &result, END]).unwrap();
        assert_eq!(
            events.require_matrices(&["execution".into()]).is_ok(),
            status == "executed"
        );
        assert!(events.require_matrices(&["missing".into()]).is_err());
    }
}
