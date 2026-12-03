//! 实际运行 gate 与独立 Cargo/libtest 夹具，验证报告与退出码，而非只测内部判断。
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

#[path = "gate/guards.rs"]
mod guards;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}
fn directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = root().join("target/gate-tests").join(format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}
fn run(plan: Value, extra: &[&str]) -> (i32, Value) {
    run_with_env(plan, extra, &[])
}
fn run_with_env(plan: Value, extra: &[&str], environment: &[(&str, Option<&str>)]) -> (i32, Value) {
    let dir = directory();
    let manifest = dir.join("gates.json");
    std::fs::write(&manifest, plan.to_string()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-forge"));
    // 清掉覆盖率/包装器注入的环境，使夹具的 `cargo test` 在 llvm-cov 下仍按真实
    // 语义构建；否则 -Cinstrument-coverage 传染到夹具，构建退出 101 破坏断言。
    for name in [
        "RUSTFLAGS",
        "RUSTDOCFLAGS",
        "RUSTC_WRAPPER",
        "LLVM_PROFILE_FILE",
    ] {
        command.env_remove(name);
    }
    // 只改变这个子进程，三种配置与并行的其他测试互不污染。
    for &(name, value) in environment {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let result = command
        .current_dir(root())
        .args(["gate", "--json", "--manifest"])
        .arg(manifest)
        .args(extra)
        .output()
        .unwrap();
    let report = serde_json::from_slice(&result.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: stdout={} stderr={}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )
    });
    (result.status.code().unwrap(), report)
}
fn plan(steps: Value) -> Value {
    json!({"version":1,"subsets":["all"],"steps":steps})
}
#[test]
fn explicit_build_configuration_reaches_subprocesses_without_gate_overrides() {
    for (debug, incremental) in [
        (None, None),
        (Some("line-tables-only"), Some("1")),
        (Some("full"), Some("0")),
    ] {
        let expected = json!({"CARGO_PROFILE_TEST_DEBUG":debug,"CARGO_INCREMENTAL":incremental});
        let code = format!(
            "import json, os; expected=json.loads({}); observed={{name:os.environ.get(name) for name in expected}}; assert observed == expected, (observed, expected)",
            serde_json::to_string(&expected.to_string()).unwrap()
        );
        let (exit, report) = run_with_env(
            plan(
                json!([{"id":"build-config","description":"独立子进程观察构建配置","groups":["all"],"kind":"command","command":["python","-c",code]}]),
            ),
            &[],
            &[
                ("CARGO_PROFILE_TEST_DEBUG", debug),
                ("CARGO_INCREMENTAL", incremental),
            ],
        );
        assert_eq!(exit, 0, "{expected}: {report}");
        assert_eq!(report["ok"], true, "{report}");
    }
}
#[test]
fn missing_tool_and_unsupported_platform_remain_in_report() {
    let (code, report) = run(
        plan(json!([
            {"id":"missing","description":"missing executable","groups":["all"],"kind":"command","command":["forge-gate-deliberately-absent-tool"]},
            {"id":"platform","description":"unavailable platform","groups":["all"],"kind":"command","command":["unused"],"platforms":[{"os":"vendor16"}]}
        ])),
        &[],
    );
    assert_eq!(code, 1);
    assert_eq!(report["failed"], 1);
    assert_eq!(report["unsupported"], 1);
    assert_eq!(report["steps"].as_array().unwrap().len(), 2);
    for step in report["steps"].as_array().unwrap() {
        let log = std::fs::read_to_string(step["log"].as_str().unwrap()).unwrap();
        assert!(log.contains(step["reason"].as_str().unwrap()), "{log}");
    }
}
#[test]
fn explicit_docs_skip_is_visible_and_cannot_satisfy_required_step() {
    let (code, report) = run(
        plan(
            json!([{"id":"docs","description":"docs","groups":["all"],"kind":"docs","command":["unused"]}]),
        ),
        &["--no-docs"],
    );
    assert_eq!(code, 1);
    assert_eq!(report["skipped"], 1);
    assert_eq!(report["ok"], false);
}
#[test]
fn real_libtest_success_ignore_early_return_and_zero_selection_are_distinct() {
    let dir = directory();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname=\"gate-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        r#"
        #[test] fn executes() { println!("real output"); assert_eq!(6 * 7, 42); }
        #[test] #[ignore = "fixture unavailable"] fn ignored() { panic!("must not execute"); }
        #[test] fn early_return() { eprintln!("SKIP fixture: missing execution tool"); }
        #[test] fn matrix_compiled() { eprintln!("FORGE-TEST-EVENT {{\"version\":1,\"matrix\":\"vendor24\",\"cases\":[{{\"name\":\"a\",\"outcome\":{{\"status\":\"compiled\"}}}}]}}"); }
        #[test] fn matrix_executed() { eprintln!("FORGE-TEST-EVENT {{\"version\":1,\"matrix\":\"vendor24\",\"cases\":[{{\"name\":\"a\",\"outcome\":{{\"status\":\"executed\"}}}}]}}"); }
        #[test] fn matrix_partial() { eprintln!("FORGE-TEST-EVENT {{\"version\":1,\"matrix\":\"vendor24\",\"cases\":[{{\"name\":\"a\",\"outcome\":{{\"status\":\"executed\"}}}},{{\"name\":\"b\",\"outcome\":{{\"status\":\"unsupported\",\"reason\":\"host hardware absent\"}}}}]}}"); }
        #[test] fn matrix_mixed() { eprintln!("FORGE-TEST-EVENT {{\"version\":1,\"matrix\":\"vendor24\",\"cases\":[{{\"name\":\"a\",\"outcome\":{{\"status\":\"executed\"}}}},{{\"name\":\"b\",\"outcome\":{{\"status\":\"compiled\"}}}}]}}"); }
    "#,
    )
    .unwrap();
    for (filter, expected, code) in [
        ("executes", "passed", 0),
        ("ignored", "failed", 1),
        ("early_return", "skipped", 1),
        ("no_such_test", "failed", 1),
        ("matrix_compiled", "failed", 1),
        ("matrix_executed", "passed", 0),
        ("matrix_partial", "failed", 1),
        ("matrix_mixed", "failed", 1),
    ] {
        let (got, report) = run(
            plan(
                json!([{"id":format!("fixture-{filter}"),"description":"independent libtest","groups":["all"],
            "kind":"test","min_tests":1,"matrices": if filter.starts_with("matrix_") { vec!["vendor24"] } else { vec![] },
            "command":["cargo","test","--offline","--manifest-path",dir.join("Cargo.toml"),
                "--target-dir",dir.join("build"),"--lib",filter]}]),
            ),
            &[],
        );
        assert_eq!(got, code, "{filter}: {report}");
        assert_eq!(report["steps"][0]["status"], expected, "{report}");
        if matches!(filter, "matrix_partial" | "matrix_mixed") {
            // 外层测试成功也不能覆盖矩阵缺项，报告必须保留每项的实际结果。
            let step = &report["steps"][0];
            assert_eq!(step["exit_code"], 0, "{report}");
            let cases = &step["matrices"][0]["report"]["cases"];
            assert_eq!(cases.as_array().unwrap().len(), 2, "{report}");
            assert_eq!(cases[0]["outcome"]["status"], "executed", "{report}");
            let unexecuted = if filter == "matrix_partial" {
                "unsupported"
            } else {
                "compiled"
            };
            assert_eq!(cases[1]["outcome"]["status"], unexecuted, "{report}");
        }
    }
}

#[test]
fn shared_execution_producer_requires_the_actual_tool_and_completed_assertions() {
    let dir = directory();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let source = root().join("crates/tools/forge-tests/src/exec/evidence.rs");
    let model = root().join("crates/foundation/forge-test-model");
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname=\"producer-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nforge-test-model={{path={}}}\n",
            serde_json::to_string(&model.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        format!(
            r#"
#[path = {source}] mod evidence;
#[test] fn producer_executes() {{ evidence::with_tool("producer_executes", "vendor tool", Some("injected".into()), || assert_eq!(6 * 7, 42)); }}
#[test] fn producer_absent() {{ evidence::with_tool("producer_absent", "vendor tool", None, || panic!("must not build or execute")); }}
#[test] fn producer_fails() {{ evidence::with_tool("producer_fails", "vendor tool", Some("injected".into()), || panic!("incorrect guest value")); }}
#[test] fn producer_compiles() {{ forge_test_model::report_test("producer_compiles", || forge_test_model::Outcome::Compiled); }}
"#,
            source = serde_json::to_string(&source.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    for (filter, status, outcome) in [
        ("producer_executes", "passed", "executed"),
        ("producer_absent", "failed", "unavailable"),
        ("producer_fails", "failed", "failed"),
        ("producer_compiles", "failed", "compiled"),
    ] {
        let (code, report) = run(
            plan(json!([{
                "id":filter, "description":"actual shared producer", "groups":["all"],
                "kind":"test", "min_tests":1, "matrices":[filter],
                "command":["cargo","test","--offline","--manifest-path",dir.join("Cargo.toml"),
                    "--target-dir",dir.join("build"),"--lib",filter]
            }])),
            &[],
        );
        assert_eq!(code, i32::from(status != "passed"), "{report}");
        let step = &report["steps"][0];
        assert_eq!(step["status"], status, "{report}");
        assert_eq!(
            step["matrices"][0]["report"]["cases"][0]["outcome"]["status"], outcome,
            "{report}"
        );
        assert_eq!(step["exit_code"], if outcome == "failed" { 101 } else { 0 });
        if outcome == "unavailable" {
            assert_eq!(step["tests"]["passed"], 1);
            assert_eq!(step["tests"]["failed"], 0);
            let log = std::fs::read_to_string(step["log"].as_str().unwrap()).unwrap();
            assert!(!log.contains("must not build or execute"));
            assert!(
                step["omissions"][0]
                    .as_str()
                    .unwrap()
                    .contains("vendor tool")
            );
        }
    }
}

#[test]
fn compiled_oracles_require_tools_assertions_and_each_named_record() {
    let dir = directory();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let source = root().join("crates/backend/forge-codegen/tests/oracle/toolchain.rs");
    let model = root().join("crates/foundation/forge-test-model");
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname=\"oracle-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nforge-test-model={{path={}}}\n[[bin]]\nname=\"oracle-tool\"\npath=\"src/tool.rs\"\n[[bin]]\nname=\"broken-tool\"\npath=\"src/broken.rs\"\n",
            serde_json::to_string(&model.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("src/tool.rs"),
        r#"fn main() { match std::env::args().nth(1).as_deref() {
            Some("--version") => println!("independent fixture tool"),
            Some("--emit") => println!("verified object bytes"),
            _ => std::process::exit(3),
        } }"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("src/broken.rs"),
        "fn main() { eprintln!(\"fixture tool is broken\"); std::process::exit(2); }",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), "").unwrap();
    let built = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["build", "--offline", "-j", "2", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(dir.join("build"))
        .arg("--bins")
        .output()
        .unwrap();
    std::fs::write(dir.join("tool-build.log"), &built.stderr).unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let executable = |name: &str| {
        serde_json::to_string(
            &dir.join("build")
                .join("debug")
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
                .to_string_lossy(),
        )
        .unwrap()
    };
    std::fs::write(
        dir.join("src/lib.rs"),
        format!(
            r#"
#[path = {source}] mod toolchain;
const TOOL: &str = {tool};
const BROKEN: &str = {broken};
#[test] fn oracle_compiles() {{ toolchain::with_tools("oracle_compiles", &[TOOL], || {{
    let out = toolchain::run(TOOL, &["--emit"], std::path::Path::new("."));
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "verified object bytes");
}}); }}
#[test] fn oracle_absent() {{ toolchain::with_tools("oracle_absent", &["forge-oracle-deliberately-absent-tool"], || panic!("must not compile with missing tool")); }}
#[test] fn oracle_broken() {{ toolchain::with_tools("oracle_broken", &[BROKEN], || panic!("must not compile with broken tool")); }}
#[test] fn oracle_assertion_fails() {{ toolchain::with_tools("oracle_assertion_fails", &[TOOL], || panic!("incorrect object bytes")); }}
#[test] fn oracle_command_fails() {{ toolchain::with_tools("oracle_command_fails", &[TOOL], || {{ toolchain::run(TOOL, &["--bad"], std::path::Path::new(".")); }}); }}
#[test] fn oracle_execution_only() {{ forge_test_model::report_test("oracle_execution_only", || forge_test_model::Outcome::Executed); }}
#[test] fn oracle_partial() {{
    use forge_test_model::{{CaseResult, MatrixReport, Outcome}};
    let report = MatrixReport::new("oracle_partial", vec![
        CaseResult {{ name:"compiled".into(), outcome:Outcome::Compiled }},
        CaseResult {{ name:"missing".into(), outcome:Outcome::Unavailable {{ reason:"another oracle absent".into() }} }},
    ]).unwrap();
    eprintln!("{{}}", report.event_line().unwrap());
}}
#[test] fn oracle_missing_record() {{ assert_eq!(6 * 7, 42); }}
"#,
            source = serde_json::to_string(&source.to_string_lossy()).unwrap(),
            tool = executable("oracle-tool"),
            broken = executable("broken-tool"),
        ),
    )
    .unwrap();
    for (filter, status, outcomes, child_exit) in [
        ("oracle_compiles", "passed", vec!["compiled"], 0),
        ("oracle_absent", "failed", vec!["unavailable"], 0),
        ("oracle_broken", "failed", vec!["failed"], 101),
        ("oracle_assertion_fails", "failed", vec!["failed"], 101),
        ("oracle_command_fails", "failed", vec!["failed"], 101),
        ("oracle_execution_only", "failed", vec!["executed"], 0),
        (
            "oracle_partial",
            "failed",
            vec!["compiled", "unavailable"],
            0,
        ),
        ("oracle_missing_record", "failed", vec![], 0),
    ] {
        let (code, report) = run(
            plan(json!([{
                "id":filter, "description":"actual compiled oracle producer", "groups":["all"],
                "kind":"test", "min_tests":1, "compiled_matrices":[filter],
                "command":["cargo","test","--offline","--manifest-path",dir.join("Cargo.toml"),
                    "--target-dir",dir.join("build"),"--lib",filter]
            }])),
            &[],
        );
        assert_eq!(code, i32::from(status != "passed"), "{report}");
        let step = &report["steps"][0];
        assert_eq!(step["status"], status, "{report}");
        assert_eq!(step["exit_code"], child_exit, "{report}");
        let cases: Vec<_> = step["matrices"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|matrix| matrix["report"]["cases"].as_array().unwrap())
            .map(|case| case["outcome"]["status"].as_str().unwrap())
            .collect();
        assert_eq!(cases, outcomes, "{report}");
        let log = std::fs::read_to_string(step["log"].as_str().unwrap()).unwrap();
        assert!(!log.contains("must not compile with"), "{log}");
        if filter == "oracle_compiles" {
            assert!(step["omissions"].as_array().unwrap().is_empty());
            // 同一份 compiled 记录仍然不能满足必需机器码执行。
            let (code, rejected) = run(
                plan(json!([{
                    "id":"oracle-needs-execution", "description":"compiled is not executed", "groups":["all"],
                    "kind":"test", "min_tests":1, "matrices":[filter],
                    "command":["cargo","test","--offline","--manifest-path",dir.join("Cargo.toml"),
                        "--target-dir",dir.join("build"),"--lib",filter]
                }])),
                &[],
            );
            assert_eq!(code, 1, "{rejected}");
            assert_eq!(rejected["steps"][0]["status"], "failed");
        }
    }
}
