//! 普通 Win64 C 的向量参数和返回并不对称；分别由独立 C 调用者和接收者校验。
use super::{
    CompileOptions, CompileSession, DataLayout, MatrixReport, OptimizationLevel, Outcome, Path,
    SystemTime, UNIX_EPOCH, fs, ir, run, x86,
};
use forge_test_model::CaseResult;
use std::sync::Arc;

const SEND: &str = r#"
declare win64 <4 x float> @native(i64, <4 x float>, i64)
define win64 void @forge(ptr %src, ptr %dst, i64 %head, i64 %tail) {
entry:
  %v = load <4 x float>, ptr %src
  %r = call win64 <4 x float> @native(i64 %head, <4 x float> %v, i64 %tail)
  store <4 x float> %r, ptr %dst
  ret void
}"#;
const RECEIVE: &str = r#"
define win64 <4 x float> @forge(i64 %head, <4 x float> %v, i64 %tail) {
entry:
  %a = icmp eq i64 %head, 11
  %b = icmp eq i64 %tail, 29
  %ok = and i1 %a, %b
  br i1 %ok, label %good, label %bad
good:
  ret <4 x float> %v
bad:
  ret <4 x float> zeroinitializer
}"#;

fn execute(d: &Path, send: bool, flag: &str, options: CompileOptions) -> Result<(), String> {
    fs::write(
        d.join("native.c"),
        include_str!("../fixtures/win64-vector.c"),
    )
    .unwrap();
    let role = if send {
        "-DFORGE_SEND"
    } else {
        "-DFORGE_RECEIVE"
    };
    let flags = [
        "--target=x86_64-pc-windows-msvc",
        "-std=c17",
        "-ffreestanding",
        "-fno-stack-protector",
        "-Wall",
        "-Wextra",
        "-Werror",
        role,
        flag,
    ];
    for (tag, output) in [
        ("clang", &["-c", "native.c", "-o", "native.obj"][..]),
        (
            "layout",
            &["-S", "-emit-llvm", "native.c", "-o", "layout.ll"][..],
        ),
    ] {
        run(
            d,
            tag,
            Path::new("clang"),
            &[&flags[..], output].concat(),
            0,
        )?;
    }
    // 从本次 C 对象取 COFF 目标，从同一编译器取布局；不从运行测试的宿主推定。
    let target =
        forge_object::TargetConfig::from_object(&fs::read(d.join("native.obj")).unwrap()).unwrap();
    let ll = fs::read_to_string(d.join("layout.ll")).unwrap();
    let layout = ll
        .lines()
        .find_map(|v| v.strip_prefix("target datalayout = \"")?.strip_suffix('"'))
        .ok_or("缺目标布局")?;
    let src = if send { SEND } else { RECEIVE };
    fs::write(d.join("forge.ir"), src).unwrap();
    let mut m: ir::Module = forge_ir_llvm_parser::parse_module(src).map_err(|e| e.to_string())?;
    m.set_data_layout(DataLayout::parse(layout).map_err(|e| e.to_string())?);
    let compiled = CompileSession::for_module(x86::TargetMachine::new(), &m)
        .map_err(|e| e.to_string())?
        .with_options(options.with_object_target(Some(Arc::new(target.clone()))))
        .compile_module(&m)
        .map_err(|e| e.to_string())?;
    let obj = forge_object::write_module(&compiled, &[]).map_err(|e| e.to_string())?;
    assert_eq!(
        forge_object::TargetConfig::from_object(&obj).unwrap(),
        target
    );
    fs::write(d.join("forge.obj"), obj).unwrap();
    run(
        d,
        "link",
        Path::new("lld-link"),
        &[
            "/entry:entry",
            "/subsystem:console",
            "/nodefaultlib",
            "/out:probe.exe",
            "native.obj",
            "forge.obj",
        ],
        0,
    )?;
    run(d, "exec", &d.join("probe.exe"), &[], 0)
}

#[test]
fn win64_vector_bidirectional() {
    let base = std::env::var_os("FORGE_WIN64_COPY_RESULT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_TARGET_TMPDIR").into());
    let root = base.join(format!(
        "wv-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let mut rows = Vec::new();
    for (level, flag, options) in [
        ("O0", "-O0", CompileOptions::off()),
        ("O2", "-O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for (role, send) in [("forge-calls-clang", true), ("clang-calls-forge", false)] {
            let name = format!("{level}-{role}");
            let d = root.join(&name);
            fs::create_dir(&d).unwrap();
            rows.push(CaseResult::observe(name, || {
                execute(&d, send, flag, options.clone()).unwrap();
                Outcome::Executed
            }));
        }
    }
    let report = MatrixReport::new("win64_vector_bidirectional", rows).unwrap();
    let event = report.event_line().unwrap();
    fs::write(root.join("matrix.event"), format!("{event}\n")).unwrap();
    eprintln!("{event}");
    assert_eq!(report.counts().executed, 4, "{report:?}");
}
