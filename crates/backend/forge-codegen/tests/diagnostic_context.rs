//! 用实际事件与子进程 stderr 验证请求隔离；不修改测试进程全局环境。
use forge_codegen::{CompileOptions, CompileSession, DiagnosticOptions, Parallelism, Trace};
use forge_ir::{FunctionBuilder, FunctionSignature, Module, TypeId};
#[path = "common/executor_machine.rs"]
mod executor_machine;

#[test]
fn pipeline_has_no_ambient_diagnostic_reads() {
    // 行为探针无法覆盖每个深层分支；守卫禁止诊断环境查询和旧缓存入口回流。
    // 仅扫描生产文件，架构常量与测试夹具的主机模拟不属于诊断查询。
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pipeline");
    let mut pending = vec![root];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.contains("test") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let production = text.split("#[cfg(test)]").next().unwrap();
            for line in production
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
            {
                for forbidden in [
                    "env::var",
                    "env::set_var",
                    "diagnostics::knob",
                    "diagnostics::trace(",
                    "trace::knob",
                ] {
                    assert!(
                        !line.contains(forbidden),
                        "ambient config in {}: {line}",
                        path.display()
                    );
                }
            }
        }
    }
}

#[test]
fn failed_emission_has_a_stage_and_never_reports_success() {
    let path = temp("failure").join("events.jsonl");
    let _ = std::fs::remove_file(&path);
    let module = module("failed", 1);
    let options = CompileOptions::off().with_diagnostics(
        DiagnosticOptions::new().with_event_path(Some(path.to_str().unwrap().into())),
    );
    let session = CompileSession::new(executor_machine::InterruptMachine::new(
        3,
        Default::default(),
    ))
    .with_options(options);
    let error = session
        .compile(module.iter_functions().next().unwrap())
        .unwrap_err();
    assert_eq!(error.stage(), forge_codegen::Stage::Emit);
    let events = std::fs::read_to_string(path).unwrap();
    assert!(events.contains("CAPABILITY-GAP") && events.contains("\"stage\":\"emit\""));
    assert!(!events.contains("COMPILE-DONE") && !events.contains("EMIT-SUMMARY"));
}

fn module(prefix: &str, count: usize) -> Module {
    let mut module = Module::new();
    for i in 0..count {
        let mut b = FunctionBuilder::new(
            format!("{prefix}_{i}"),
            module.types.clone(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        b.create_block_here();
        let value = b.const_int(42i64, TypeId::I64);
        b.ret(&[value]);
        module.add_function(b.finish().unwrap());
    }
    module
}
fn temp(name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/diagnostics")
        .join(format!("{}-{name}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn concurrent_modules_and_direct_requests_keep_their_own_event_paths() {
    let dir = temp("isolation");
    std::thread::scope(|scope| {
        for index in 0..3 {
            let path = dir.join(format!("{index}.jsonl"));
            let _ = std::fs::remove_file(&path);
            scope.spawn(move || {
                let prefix = format!("owner{index}");
                let module = module(&prefix, 12);
                let options = CompileOptions::off()
                    .with_parallel(if index == 0 {
                        Parallelism::Serial
                    } else {
                        Parallelism::Threads(3)
                    })
                    .with_diagnostics(
                        DiagnosticOptions::new()
                            .with_event_path(Some(path.to_str().unwrap().into())),
                    );
                let session = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                    .with_options(options);
                session.compile_module(&module).unwrap();
                for function in module.iter_functions() {
                    session.compile(function).unwrap();
                }
                let events = std::fs::read_to_string(&path).unwrap();
                assert_eq!(
                    events
                        .lines()
                        .filter(|line| line.contains("COMPILE-START"))
                        .count(),
                    24
                );
                assert_eq!(
                    events
                        .lines()
                        .filter(|line| line.contains("COMPILE-DONE"))
                        .count(),
                    24
                );
                for line in events.lines() {
                    assert!(
                        line.starts_with("{\"event\":") && line.ends_with('}'),
                        "partial line: {line}"
                    );
                    assert!(line.contains(&prefix), "foreign request: {line}");
                }
            });
        }
    });
}

#[test]
fn ambient_environment_cannot_override_explicit_trace_or_event_choices() {
    if std::env::var_os("FORGE_DIAGNOSTICS_CHILD").is_some() {
        let module = module("trace_only", 1);
        let function = module.iter_functions().next().unwrap();
        let session = CompileSession::new(forge_codegen::x86::TargetMachine::new());
        let plain = session.compile(function).unwrap();
        let traced = session
            .with_options(
                CompileOptions::off().with_diagnostics(
                    DiagnosticOptions::new()
                        .with_traces([Trace::CodeHex])
                        .with_function_filter(Some("trace_only".into())),
                ),
            )
            .compile(function)
            .unwrap();
        assert_eq!(plain.function.code, traced.function.code);
        return;
    }
    let path = temp("ambient").join("forbidden.jsonl");
    let _ = std::fs::remove_file(&path);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "ambient_environment_cannot_override_explicit_trace_or_event_choices",
            "--exact",
            "--nocapture",
        ])
        .env("FORGE_DIAGNOSTICS_CHILD", "1")
        .env("FORGE_TRACE_CODE_HEX", "0")
        .env("FORGE_TRACE_FN_SIZE", "1")
        .env("FORGE_TRACE_LIVE", "1")
        .env("FORGE_CODEGEN_EVENTS", &path)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {stderr}", output.status);
    assert_eq!(
        stderr.matches("fn=trace_only_0 head=").count(),
        1,
        "{stderr}"
    );
    assert!(
        !stderr.contains("[live]") && !stderr.contains("code_bytes="),
        "{stderr}"
    );
    assert!(
        !path.exists(),
        "library compilation must not read ambient event paths"
    );
}

#[test]
fn event_json_escapes_control_characters_and_write_failure_preserves_compilation() {
    use forge_isa_runtime::diagnostics::{Field, emit_to};
    let dir = temp("escaping");
    let path = dir.join("escaped.jsonl");
    let _ = std::fs::remove_file(&path);
    emit_to(
        "codegen",
        &path,
        "event\r\t",
        &[("key\n", Field::Str("\0\u{1f}\r\t\n\"\\"))],
    )
    .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    assert_eq!(
        text,
        "{\"event\":\"event\\u000d\\u0009\",\"key\\n\":\"\\u0000\\u001f\\u000d\\u0009\\n\\\"\\\\\"}\n"
    );
    let module = module("unwritable", 1);
    let function = module.iter_functions().next().unwrap();
    let session = CompileSession::new(forge_codegen::x86::TargetMachine::new());
    let expected = session.compile(function).unwrap().function.code;
    // 已存在目录不是可追加文件：这是确定的 I/O 错误，不依赖权限或平台。
    let actual = session
        .with_options(CompileOptions::off().with_diagnostics(
            DiagnosticOptions::new().with_event_path(Some(dir.to_str().unwrap().into())),
        ))
        .compile(function)
        .unwrap()
        .function
        .code;
    assert_eq!(actual, expected);
}
