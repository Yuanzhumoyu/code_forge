use super::*;
use serde_json::json;
fn fixture() -> serde_json::Value {
    json!({"version":1,"subsets":["all","vendor16"],"steps":[{"id":"vendor-test","description":"开放的目标验证",
        "groups":["all","vendor16"],"command":["cargo","test","-p","vendor"],"kind":"test","min_tests":1,
        "platforms":[{"os":"vendor-os","arch":"mcu16"}]}]})
}
#[test]
fn new_platforms_and_subsets_need_no_rust_registration() {
    let plan = Plan::parse(&fixture().to_string()).unwrap();
    let steps = plan.select("vendor16", &[]).unwrap();
    assert!(steps[0].supports("vendor-os", "mcu16"));
    assert!(!steps[0].supports("vendor-os", "mcu32"));
    assert!(plan.select("typo", &[]).is_err());
    assert!(plan.select("all", &["missing".into()]).is_err());
    assert!(
        plan.select("all", &["vendor-test".into(), "vendor-test".into()])
            .is_err()
    );
}
#[test]
fn invalid_and_empty_plans_are_rejected() {
    for change in 0..21 {
        let mut value = fixture();
        match change {
            0 => value["version"] = json!(2),
            1 => value["steps"][0]["min_tests"] = json!(0),
            2 => value["steps"][0]["command"] = json!(["cargo", "test", "--no-run"]),
            3 => value["steps"][0]["groups"] = json!(["unknown"]),
            4 => value["steps"][0]["id"] = json!("../escape"),
            5 => value["steps"] = json!([]),
            6 => value["steps"][0]["requred"] = json!(false),
            7 => value["steps"][0]["required"] = json!(false),
            8 => value["steps"][0]["command"] = json!(["cargo", "test", "--", "--no-capture"]),
            9 => value["steps"][0]["matrices"] = json!([""]),
            10 => value["steps"][0]["matrices"] = json!(["vendor16", "vendor16"]),
            11 => {
                value["steps"][0]["kind"] = json!("command");
                value["steps"][0]["min_tests"] = json!(0);
                value["steps"][0]["matrices"] = json!(["vendor16"]);
            }
            12 => value["steps"][0]["compiled_matrices"] = json!([""]),
            13 => value["steps"][0]["compiled_matrices"] = json!(["oracle", "oracle"]),
            14 => {
                value["steps"][0]["matrices"] = json!(["oracle"]);
                value["steps"][0]["compiled_matrices"] = json!(["oracle"]);
            }
            15 => {
                value["steps"][0]["kind"] = json!("command");
                value["steps"][0]["min_tests"] = json!(0);
                value["steps"][0]["compiled_matrices"] = json!(["oracle"]);
            }
            16 => value["steps"][0]["checked_matrices"] = json!([""]),
            17 => value["steps"][0]["checked_matrices"] = json!(["source", "source"]),
            18 => {
                value["steps"][0]["checked_matrices"] = json!(["source"]);
                value["steps"][0]["compiled_matrices"] = json!(["source"]);
            }
            19 => {
                value["steps"][0]["checked_matrices"] = json!(["source"]);
                value["steps"][0]["matrices"] = json!(["source"]);
            }
            20 => {
                value["steps"][0]["kind"] = json!("command");
                value["steps"][0]["min_tests"] = json!(0);
                value["steps"][0]["checked_matrices"] = json!(["source"]);
            }
            _ => unreachable!(),
        }
        assert!(Plan::parse(&value.to_string()).is_err(), "{change}");
    }
}
#[test]
fn required_omissions_never_report_success() {
    for status in [
        Status::Passed,
        Status::Failed,
        Status::Skipped,
        Status::Unsupported,
    ] {
        let mut report = Report {
            steps: vec![Result {
                step: "one".into(),
                status,
                reason: "reason".into(),
                exit_code: None,
                seconds: 0.0,
                tests: Counts::default(),
                log: String::new(),
                omissions: vec![],
                matrices: vec![],
            }],
            ..Default::default()
        };
        report.finish();
        assert_eq!(report.ok, status == Status::Passed);
        assert_eq!(
            report.passed + report.failed + report.skipped + report.unsupported,
            1
        );
    }
    let mut empty = Report::default();
    empty.finish();
    assert!(!empty.ok);
}
#[test]
fn repository_plan_preserves_guards_and_feature_profiles() {
    let plan = Plan::parse(include_str!("../../../../../../../verification/gates.json")).unwrap();
    // 核对必需身份而不是总数：新增守卫无需改计数，漏掉旧守卫也不能用别的项抵消。
    let guards = plan.select("guards", &[]).unwrap();
    for id in [
        "file_size_ratchet",
        "error_taxonomy",
        "events_guard",
        "classification_single_entry",
        "capability_gaps",
        "abi_target_real",
        "reg_name_table",
        "rustc_doc_counts",
        "workarounds_guard",
        "source_guard",
        "trace_knobs",
        "entity_tables",
        "generic_pipeline_is_isa_neutral",
        "no_hardcoded_widths",
        "library_surface",
        "lowering_read_path",
        "conv_registry_read_path",
        "read_path_budget",
        "text_feature_gate",
        "data_layout_single_source",
        "metadata_single_write",
        "entity_privatization",
        "open_set_boundary",
        "error_codes_match_doc",
        "schema_guard",
        "lint_shipped",
        "determinism",
        "field_names",
        "short_form_fold",
        "machine_shape_table",
        "lowering_attrs_once",
        "generality_guard",
        "move_derive",
    ] {
        assert!(
            guards.iter().any(|step| step.id == id),
            "缺少必需源码守卫 {id}"
        );
    }
    let profiles = plan.select("features", &[]).unwrap();
    for (id, command) in [
        ("toolchain", "python verification/toolchain.py verify"),
        (
            "text-gate",
            "cargo clippy -p forge-ir --no-default-features --lib -- -D warnings",
        ),
        (
            "codegen-default-build",
            "cargo build -p forge-codegen --lib",
        ),
        (
            "codegen-no-default-build",
            "cargo build -p forge-codegen --lib --no-default-features",
        ),
        (
            "codegen-jit-build",
            "cargo build -p forge-codegen --lib --no-default-features --features jit",
        ),
        (
            "codegen-default",
            "cargo check -p forge-codegen --all-targets",
        ),
        (
            "codegen-no-default",
            "cargo check -p forge-codegen --no-default-features --all-targets",
        ),
        (
            "codegen-jit",
            "cargo check -p forge-codegen --no-default-features --features jit --all-targets",
        ),
        (
            "codegen-all",
            "cargo check -p forge-codegen --all-features --all-targets",
        ),
        (
            "codegen-rust-abi",
            "cargo check -p forge-codegen --all-targets --no-default-features --features jit_rust_abi",
        ),
    ] {
        let step = profiles
            .iter()
            .find(|step| step.id == id)
            .unwrap_or_else(|| panic!("缺少独立特性验证 {id}"));
        assert_eq!(
            step.command,
            command.split_whitespace().collect::<Vec<_>>(),
            "{id}"
        );
    }
    assert!(
        !plan
            .select("rustc", &[])
            .unwrap()
            .iter()
            .any(|s| s.command.iter().any(|a| a == "--skip"))
    );
    let audit = plan.select("audit", &[]).unwrap();
    for (id, minimum) in [
        ("audit-memory", 31),
        ("audit-memory-native", 1),
        ("audit-jit-safety", 14),
        ("audit-jit-values", 12),
        ("audit-link-target", 36),
        ("global-data-contracts", 12),
        ("jit-link-contracts", 8),
        ("jit-link-session", 7),
        ("jit-publication", 3),
        ("audit-compile-context", 6),
        ("compile-executor", 8),
        ("rustc-configuration-model", 9),
        ("rustc-configuration", 5),
        ("rustc-unsized-boundary", 1),
        ("rustc-debug-locations-model", 2),
        ("rustc-debug-locations-gdb", 3),
        ("rustc-native-tls-imports", 1),
        ("audit-plugin", 15),
        ("plugin-frame-contracts", 13),
        ("plugin-compatibility", 1),
        ("plugin-server-contracts", 8),
        ("plugin-independent-library", 13),
        ("plugin-library-lifetime", 3),
        ("plugin-no-default-library", 1),
        ("audit-object-relocs", 6),
        ("object-writer-atomicity", 4),
        ("clang-abi-aapcs64", 4),
        ("clang-abi-sysv64", 2),
        ("clang-abi-win64", 2),
        ("abi-aapcs64-hva-model", 7),
        ("abi-variadic-model", 19),
        ("abi-source-sret-wire", 4),
        ("abi-call-registers", 2),
        ("abi-spill-edits", 5),
        ("abi-inreg-model", 5),
        ("abi-inreg-pipeline", 2),
        ("abi-inreg-boundaries", 2),
        ("abi-hidden-sret-model", 9),
        ("abi-hidden-sret-pipeline", 3),
        ("abi-hidden-sret-boundaries", 2),
        ("abi-hidden-sret-llvm-guests", 2),
        ("abi-hidden-sret-llvm-host", 1),
        ("scalar-bitcast-pipeline", 2),
        ("scalar-bitcast-boundaries", 2),
    ] {
        let step = audit
            .iter()
            .find(|step| step.id == id)
            .unwrap_or_else(|| panic!("缺少原审查验收步骤 {id}"));
        assert!(step.kind == Kind::Test);
        assert!(step.min_tests >= minimum, "{id} 不能降低原验收覆盖");
        assert!(!step.command.iter().any(|arg| arg == "--skip"));
    }
    // 各系统使用同一完整套件；目标模型检查覆盖发行清单，
    // 链接与发布的机器码调用另由独立宿主能力及执行矩阵确认。
    for id in [
        "audit-compile-context",
        "global-data-contracts",
        "compile-executor",
        "jit-link-contracts",
        "jit-link-session",
        "jit-publication",
        "plugin-compatibility",
        "rustc-native-tls-imports",
    ] {
        let step = plan.steps.iter().find(|step| step.id == id).unwrap();
        assert!(step.platforms.is_empty(), "{id} 不得限制宿主架构");
        for group in ["linux", "windows", "macos", "audit"] {
            assert!(step.groups.iter().any(|item| item == group), "{id}/{group}");
        }
    }
    // 原生与跨宿主必须发布同一执行矩阵，外层libtest不能掩盖内部零执行。
    let tls = plan
        .steps
        .iter()
        .find(|step| step.id == "rustc-native-tls-imports")
        .unwrap();
    assert_eq!(tls.matrices, ["native_tls_imports"]);
    // 链接契约与会话行为迁至跨平台门禁；保留原总下界和套件，不重复计算。
    let legacy = plan
        .steps
        .iter()
        .find(|step| step.id == "audit-link-target")
        .unwrap();
    let links = plan
        .steps
        .iter()
        .find(|step| step.id == "jit-link-contracts")
        .unwrap();
    let publication = plan
        .steps
        .iter()
        .find(|step| step.id == "jit-publication")
        .unwrap();
    let sessions = plan
        .steps
        .iter()
        .find(|step| step.id == "jit-link-session")
        .unwrap();
    let data = plan
        .steps
        .iter()
        .find(|step| step.id == "global-data-contracts")
        .unwrap();
    assert!(legacy.min_tests + data.min_tests + links.min_tests + sessions.min_tests >= 63);
    assert!(!legacy.command.iter().any(|arg| arg == "jit_link_contracts"));
    assert!(!legacy.command.iter().any(|arg| arg == "jit_link_session"));
    // 数据契约迁入一个跨平台完整入口，不重复执行或降低原总覆盖。
    assert_eq!(
        data.command,
        "cargo test -p forge-codegen --all-features --test global_data --test jit_data_contracts"
            .split_whitespace()
            .collect::<Vec<_>>()
    );
    assert_eq!(data.checked_matrices.len(), 12);
    assert_eq!(data.matrices.len(), 1);
    for suite in ["global_data", "jit_data_contracts"] {
        assert!(!legacy.command.iter().any(|arg| arg == suite));
    }
    for (step, suite, checked, executed) in [
        (links, "jit_link_contracts", 8, 1),
        (sessions, "jit_link_session", 7, 5),
        (publication, "jit_publication", 3, 1),
    ] {
        assert!(
            step.command
                .windows(2)
                .any(|args| args == ["--test", suite])
        );
        assert!(
            !step
                .command
                .iter()
                .any(|arg| arg == "--lib" || arg == "--skip")
        );
        assert_eq!(step.checked_matrices.len(), checked);
        assert_eq!(step.matrices.len(), executed);
    }
    // 值契约遍历发行清单，宿主调用由独立矩阵证明；没有实际调用不能只靠libtest过关。
    let values = plan
        .steps
        .iter()
        .find(|step| step.id == "audit-jit-values")
        .unwrap();
    assert!(values.platforms.is_empty(), "值契约不得按宿主架构排除");
    // 同一个完整程序供宿主和客体执行；禁止恢复为仅筛选库测试的命令。
    assert!(
        values
            .command
            .windows(2)
            .any(|args| args == ["--test", "jit_values"])
    );
    assert!(
        !values
            .command
            .iter()
            .any(|arg| arg == "--lib" || arg == "--skip")
    );
    assert_eq!(values.checked_matrices.len(), 12);
    assert_eq!(values.matrices.len(), 5);
    // 六项上下文行为完整遍历发行清单；实际调用另有非零执行证据，不能恢复架构筛选。
    let contexts = plan
        .steps
        .iter()
        .find(|step| step.id == "audit-compile-context")
        .unwrap();
    assert!(contexts.platforms.is_empty());
    assert_eq!(contexts.checked_matrices.len(), 6);
    assert_eq!(contexts.matrices.len(), 2);
    for suite in ["compile_context", "jit_context"] {
        assert!(
            contexts
                .command
                .windows(2)
                .any(|args| args == ["--test", suite])
        );
    }
    assert!(
        !contexts
            .command
            .iter()
            .any(|arg| arg == "--lib" || arg == "--skip")
    );
    for group in ["linux", "windows", "macos", "audit"] {
        assert!(values.groups.iter().any(|item| item == group));
    }
    for (id, minimum) in [
        ("guest-result-protocol", 4),
        ("guest-image-model", 5),
        ("guest-permissions-qemu", 2),
        ("memory-effects-qemu", 2),
        ("atomic-access-riscv64", 2),
        ("low-level-jit-safety", 2),
        ("abi-default-target", 6),
        ("object-linker-oracle", 3),
        ("relocation-branch-ranges", 12),
        ("rustc-opt-levels", 3),
    ] {
        let step = plan.steps.iter().find(|step| step.id == id).unwrap();
        assert!(step.kind == Kind::Test && step.min_tests >= minimum);
        assert!(!step.command.iter().any(|arg| arg == "--skip"));
    }
    for id in ["rustc-configuration-model", "rustc-configuration"] {
        let step = plan.steps.iter().find(|step| step.id == id).unwrap();
        assert!(step.platforms.is_empty(), "{id} 不能按宿主架构限制配置契约");
    }
    for (id, matrices) in [
        (
            "clang-abi-aapcs64",
            &[
                "clang_aapcs64_bidirectional",
                "clang_aapcs64_variadic",
                "clang_aapcs64_hva",
                "clang_aapcs64_variadic_hva",
            ][..],
        ),
        (
            "clang-abi-sysv64",
            &["clang_sysv64_bidirectional", "clang_sysv64_variadic"][..],
        ),
        (
            "clang-abi-win64",
            &["clang_win64_bidirectional", "clang_win64_variadic"][..],
        ),
    ] {
        let step = plan.steps.iter().find(|step| step.id == id).unwrap();
        for &matrix in matrices {
            assert!(
                step.matrices.iter().any(|actual| actual == matrix),
                "{id} 缺少 {matrix}"
            );
        }
    }
    let linker = plan
        .steps
        .iter()
        .find(|step| step.id == "object-linker-oracle")
        .unwrap();
    assert!(linker.matrices.is_empty() && linker.checked_matrices.is_empty());
    assert_eq!(
        linker.compiled_matrices,
        ["object_link_elf", "object_link_coff", "object_link_macho"]
    );
}
