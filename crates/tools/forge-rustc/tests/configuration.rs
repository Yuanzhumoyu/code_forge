//! 真实 rustc 后端的配置边界；只交付对象，不依赖宿主 ISA、链接器或可执行入口。
use object_file::{Object, ObjectSymbol};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SOURCE: &str = r#"
#![no_std]
#[unsafe(no_mangle)]
pub extern "C" fn forge_config_probe(input: u32) -> u32 { (input + 7) * 3 }
macro_rules! probe {
    ($name:ident, $n:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(input: u32) -> u32 { (input + $n) * 3 }
    }
}
probe!(config_01, 1); probe!(config_02, 2); probe!(config_03, 3);
probe!(config_04, 4); probe!(config_05, 5); probe!(config_06, 6);
probe!(config_07, 7); probe!(config_08, 8); probe!(config_09, 9);
probe!(config_10, 10); probe!(config_11, 11);
"#;

struct Fixture {
    directory: PathBuf,
    backend: PathBuf,
}

struct Run {
    directory: PathBuf,
    output: Output,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let backend = workspace.join("target/debug").join(format!(
            "{}forge_rustc{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        assert!(
            backend.is_file(),
            "build forge-rustc first: {}",
            backend.display()
        );
        let base = workspace.join("target/tmp/rustc-configuration");
        std::fs::create_dir_all(&base).unwrap();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = base.join(format!("{}-{stamp}-{label}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("probe.rs"), SOURCE).unwrap();
        Self { directory, backend }
    }

    fn run(
        &self,
        name: &str,
        rustc_level: &str,
        override_level: Option<&OsStr>,
        extra: &[(&str, &str)],
        threads: usize,
    ) -> Run {
        self.run_options(name, rustc_level, override_level, extra, threads, &[])
    }

    #[allow(clippy::too_many_arguments)]
    fn run_options(
        &self,
        name: &str,
        rustc_level: &str,
        override_level: Option<&OsStr>,
        extra: &[(&str, &str)],
        threads: usize,
        rustc_args: &[&str],
    ) -> Run {
        let directory = self.directory.join(name);
        std::fs::create_dir(&directory).unwrap();
        let mut command = Command::new("rustc");
        // 仅修改子进程；开发者终端中的调试配置不能污染另一条测试请求。
        for (key, _) in std::env::vars_os() {
            if key
                .to_str()
                .is_some_and(|key| key.starts_with("FORGE_") || key == "DBG_CODE")
            {
                command.env_remove(key);
            }
        }
        command
            .arg(format!("-Zcodegen-backend={}", self.backend.display()))
            .arg(format!("-Zthreads={threads}"))
            .arg(format!("-Copt-level={rustc_level}"))
            .args([
                "-Cpanic=abort",
                "-Coverflow-checks=off",
                "-Ccodegen-units=1",
            ])
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--crate-name=forge_config",
                "--emit=obj",
            ])
            .arg(self.directory.join("probe.rs"))
            .arg("--out-dir")
            .arg(&directory)
            .env("FORGE_CODEGEN_EVENTS", directory.join("events.jsonl"))
            .env("FORGE_OPT_DUMP_EACH", "1");
        if let Some(value) = override_level {
            command.env("FORGE_OPT_LEVEL", value);
        }
        for (key, value) in extra {
            command.env(key, value);
        }
        command.args(rustc_args);
        std::fs::write(directory.join("command.txt"), format!("{command:?}\n")).unwrap();
        let output = command.output().expect("start rustc");
        std::fs::write(directory.join("stdout.log"), &output.stdout).unwrap();
        std::fs::write(directory.join("stderr.log"), &output.stderr).unwrap();
        std::fs::write(directory.join("status.txt"), format!("{}\n", output.status)).unwrap();
        Run { directory, output }
    }
}

impl Run {
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn assert_success(&self) -> Vec<u8> {
        assert!(
            self.output.status.success(),
            "{}: {}",
            self.directory.display(),
            self.stderr()
        );
        let bytes = std::fs::read(self.directory.join("forge_codegen_output.o")).unwrap();
        let object = object_file::File::parse(bytes.as_slice()).unwrap();
        for name in std::iter::once("forge_config_probe".to_owned())
            .chain((1..12).map(|n| format!("config_{n:02}")))
        {
            assert!(
                object.symbols().any(|symbol| {
                    symbol.is_definition()
                        && symbol
                            .name()
                            .is_ok_and(|actual| actual == name || actual == format!("_{name}"))
                }),
                "missing definition {name}"
            );
        }
        let events = std::fs::read_to_string(self.directory.join("events.jsonl")).unwrap();
        for name in std::iter::once("forge_config_probe".to_owned())
            .chain((1..12).map(|n| format!("config_{n:02}")))
        {
            let function = format!("\"fn\":\"{name}\"");
            for event in ["COMPILE-START", "COMPILE-DONE"] {
                assert_eq!(
                    events
                        .lines()
                        .filter(|line| line.contains(&function) && line.contains(event))
                        .count(),
                    1,
                    "{name}: {event}"
                );
            }
        }
        bytes
    }

    fn assert_rejected(&self, variable: &str) {
        assert!(
            !self.output.status.success(),
            "{variable} silently accepted"
        );
        assert!(self.stderr().contains(variable), "{}", self.stderr());
        for entry in std::fs::read_dir(&self.directory).unwrap() {
            let path = entry.unwrap().path();
            assert!(
                !path
                    .extension()
                    .is_some_and(|ext| ext == "o" || ext == "obj"),
                "unexpected object: {}",
                path.display()
            );
        }
        assert!(
            !self.directory.join("events.jsonl").exists(),
            "invalid configuration reached codegen"
        );
        println!(
            "configuration: rejected {variable}, fixture={}",
            self.directory.display()
        );
    }

    fn assert_pipeline(&self, level: u8, const_fold: bool) {
        let stderr = self.stderr();
        let passes = stderr
            .split("[forge-opt] === IR after pass '")
            .skip(1)
            .filter(|chunk| chunk.contains("@forge_config_probe("))
            .map(|chunk| chunk.split('\'').next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(passes.is_empty(), level == 0, "{passes:?}");
        assert_eq!(
            passes.contains(&"const-fold"),
            level > 0 && const_fold,
            "{passes:?}"
        );
        assert_eq!(passes.contains(&"licm"), level >= 2, "{passes:?}");
        // O2 起 mem2reg 就是常规管线的一部分（O3 在 inline 后再跑一次）。
        assert_eq!(passes.contains(&"mem2reg"), level >= 2, "{passes:?}");
        println!(
            "configuration: level={level}, passes={}, fixture={}",
            passes.len(),
            self.directory.display()
        );
    }
}

#[test]
fn invalid_configuration_fails_before_object_delivery() {
    let fixture = Fixture::new("invalid");
    for (i, value) in ["", "4", "s", "z", "O2", "auto", " 2", "2 ", "二"]
        .iter()
        .enumerate()
    {
        fixture
            .run(&format!("level-{i}"), "2", Some(OsStr::new(value)), &[], 1)
            .assert_rejected("FORGE_OPT_LEVEL");
    }
    // 真正不可解码的 OS 值；生产解析没有针对操作系统的分支。
    #[cfg(windows)]
    let invalid = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    #[cfg(unix)]
    let invalid = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    };
    #[cfg(any(windows, unix))]
    {
        let run = fixture.run("non-unicode", "2", Some(&invalid), &[], 1);
        run.assert_rejected("FORGE_OPT_LEVEL");
        assert!(run.stderr().contains("UTF-8"));
    }
    for (i, pair) in [
        ("FORGE_OPT_VERIFY", "on"),
        ("FORGE_OPT_DUMP_EACH", "yes"),
        ("FORGE_OPT_DUMP_IR", "yes"),
        ("FORGE_OPT_SKIP", "const-fold,"),
        ("FORGE_DISABLE_LICM", "0"),
        ("FORGE_TRACE_LIVE", "yes"),
        ("FORGE_VERIFY_FIELDS", "1"),
        ("FORGE_VERIFY_REGALLOC", "1"),
        ("FORGE_CODEGEN_EVENTS", ""),
        ("DBG_CODE", "0"),
    ]
    .iter()
    .enumerate()
    {
        fixture
            .run(&format!("option-{i}"), "2", None, &[*pair], 1)
            .assert_rejected(pair.0);
    }
    for (i, pair) in [
        ("FORGE_TRACE_MIR", "yes"),
        ("FORGE_TRACE_DW", ""),
        ("FORGE_TRACE_SYM", "on"),
        ("FORGE_TRACE_MISSPELLED", "1"),
        ("FORGE_SINGLE_OBJECT", "yes"),
        ("FORGE_CODEGEN_THREADS", ""),
        ("FORGE_CODEGEN_THREADS", "-1"),
        ("FORGE_CODEGEN_THREADS", " 2"),
        ("FORGE_CODEGEN_THREADS", "2 "),
    ]
    .iter()
    .enumerate()
    {
        fixture
            .run(&format!("frontend-option-{i}"), "2", None, &[*pair], 1)
            .assert_rejected(pair.0);
    }
}

#[test]
fn rustc_levels_and_explicit_overrides_reach_the_actual_pipeline() {
    let fixture = Fixture::new("levels");
    for (rustc_level, expected) in [("0", 0), ("1", 1), ("2", 2), ("3", 3), ("s", 2), ("z", 2)] {
        let run = fixture.run(
            &format!("inherited-{rustc_level}"),
            rustc_level,
            None,
            &[],
            1,
        );
        run.assert_success();
        run.assert_pipeline(expected, true);
        for level in ["0", "1", "2", "3"] {
            let run = fixture.run(
                &format!("override-{rustc_level}-{level}"),
                rustc_level,
                Some(OsStr::new(level)),
                &[],
                1,
            );
            run.assert_success();
            run.assert_pipeline(level.parse().unwrap(), true);
        }
    }
    let run = fixture.run(
        "disabled-pass",
        "1",
        None,
        &[
            ("FORGE_OPT_SKIP", "const-fold"),
            ("FORGE_OPT_VERIFY", "error"),
        ],
        1,
    );
    run.assert_success();
    run.assert_pipeline(1, false);
}

#[test]
fn concurrent_rustc_requests_keep_their_parallel_configuration() {
    let fixture = Fixture::new("parallel");
    let runs = std::thread::scope(|scope| {
        let off = scope.spawn(|| {
            fixture.run(
                "off-parallel",
                "0",
                None,
                &[
                    ("FORGE_CODEGEN_THREADS", "4"),
                    ("FORGE_VERIFY_FIELDS", "off"),
                ],
                4,
            )
        });
        let optimized = scope.spawn(|| {
            fixture.run(
                "optimized-parallel",
                "0",
                Some(OsStr::new("3")),
                &[
                    ("FORGE_CODEGEN_THREADS", "4"),
                    ("FORGE_VERIFY_REGALLOC", "on"),
                    ("FORGE_VERIFY_FIELDS", "on"),
                    ("FORGE_OPT_VERIFY", "error"),
                ],
                4,
            )
        });
        [
            (off.join().unwrap(), "0", 0),
            (optimized.join().unwrap(), "3", 3),
        ]
    });
    for (parallel, value, level) in runs {
        let bytes = parallel.assert_success();
        parallel.assert_pipeline(level, true);
        assert!(
            parallel.stderr().contains("提交到 rustc 查询池"),
            "parallel path was not entered"
        );
        let serial = fixture.run(
            &format!("serial-{value}"),
            "0",
            Some(OsStr::new(value)),
            &[],
            1,
        );
        assert_eq!(
            bytes,
            serial.assert_success(),
            "serial/parallel object differs at level {level}"
        );
        serial.assert_pipeline(level, true);
    }
}

#[test]
fn frontend_snapshots_control_real_mir_symbols_and_dwarf() {
    let fixture = Fixture::new("frontend-traces");
    std::fs::write(
        fixture.directory.join("probe.rs"),
        format!(
            "{SOURCE}\n{}",
            r#"
pub struct ConfigPoint { pub x: u32, pub y: u32 }
#[unsafe(no_mangle)]
pub extern "C" fn config_struct_probe(input: u32) -> u32 {
    let point = ConfigPoint { x: input, y: 7 };
    point.x + point.y
}
"#
        ),
    )
    .unwrap();
    let compile = |name, enabled| {
        fixture.run_options(
            name,
            "0",
            None,
            &[
                ("FORGE_TRACE_IR", enabled),
                ("FORGE_TRACE_MIR", enabled),
                ("FORGE_TRACE_SYM", enabled),
                ("FORGE_TRACE_DW", enabled),
                ("FORGE_CODEGEN_THREADS", "2"),
            ],
            4,
            &["-Cdebuginfo=2"],
        )
    };
    let (off, on) = std::thread::scope(|scope| {
        let off = scope.spawn(|| compile("off", "0"));
        let on = scope.spawn(|| compile("on", "1"));
        (off.join().unwrap(), on.join().unwrap())
    });
    let baseline = off.assert_success();
    assert_eq!(
        baseline,
        on.assert_success(),
        "trace changed object or DWARF bytes"
    );
    for marker in [
        "[ir] ",
        "[forge] === IR dump:",
        "[forge] MIR body dump:",
        "[forge] sym for",
        "[dw-struct]",
    ] {
        assert!(!off.stderr().contains(marker), "0 enabled {marker}");
        assert!(
            on.stderr().contains(marker),
            "1 did not enable {marker}: {}",
            on.stderr()
        );
    }
    let next = compile("later-off", "0");
    assert_eq!(baseline, next.assert_success());
    assert!(!next.stderr().contains("[dw-struct]"));
    assert!(!next.stderr().contains("[ir] "));
    #[cfg(windows)]
    {
        let mixed_case = fixture.run_options(
            "mixed-case",
            "0",
            None,
            &[("forge_trace_mir", "1")],
            1,
            &["-Cdebuginfo=2"],
        );
        assert_eq!(baseline, mixed_case.assert_success());
        assert!(mixed_case.stderr().contains("[forge] MIR body dump:"));
    }
    println!(
        "frontend snapshot: IR/MIR/symbol/DWARF off/on/off preserve object bytes, fixture={}",
        fixture.directory.display()
    );
}

#[test]
fn requested_lanes_and_single_object_control_actual_dispatch() {
    let fixture = Fixture::new("dispatch");
    let baseline = fixture.run("serial", "0", None, &[], 1).assert_success();
    for (value, parallel) in [("0", false), ("1", false), ("2", true)] {
        let run = fixture.run(
            &format!("dispatch-{value}"),
            "0",
            None,
            &[("FORGE_CODEGEN_THREADS", value)],
            4,
        );
        assert_eq!(baseline, run.assert_success());
        assert_eq!(run.stderr().contains("提交到 rustc 查询池"), parallel);
        if parallel {
            let line = run
                .stderr()
                .lines()
                .find(|line| line.contains(" lanes"))
                .unwrap()
                .to_owned();
            let lanes = line
                .split(" CGU，")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            assert!((1..=2).contains(&lanes));
        }
    }
    let no_pool = fixture.run("no-pool", "0", None, &[("FORGE_CODEGEN_THREADS", "2")], 1);
    assert_eq!(baseline, no_pool.assert_success());
    assert!(no_pool.stderr().contains("但 rustc 无并行前端"));
    // 多模块迫使 rustc 保留多个 CGU；强制单对象必须改变实际交付的对象数量。
    let objects = Fixture::new("object-dispatch");
    let source = (0..8).map(|n| format!("pub mod module_{n} {{ #[unsafe(no_mangle)] pub extern \"C\" fn module_fn_{n}(x:u32)->u32 {{ x+{n} }} }}\n")).collect::<String>();
    std::fs::write(
        objects.directory.join("probe.rs"),
        format!("{SOURCE}\n{source}"),
    )
    .unwrap();
    let backend_objects = |run: &Run| {
        assert!(run.output.status.success(), "{}", run.stderr());
        std::fs::read_dir(&run.directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                // --emit=obj 另由 rustc 复制／合并为 forge_config.o；本断言检查后端产物。
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("forge_codegen_output")
                    && path
                        .extension()
                        .is_some_and(|ext| ext == "o" || ext == "obj")
            })
            .collect::<Vec<_>>()
    };
    let multi = objects.run_options(
        "multi",
        "0",
        None,
        &[("FORGE_SINGLE_OBJECT", "0")],
        1,
        &["-Ccodegen-units=8"],
    );
    let single = objects.run_options(
        "single",
        "0",
        None,
        &[("FORGE_SINGLE_OBJECT", "1")],
        1,
        &["-Ccodegen-units=8"],
    );
    assert!(
        backend_objects(&multi).len() > 1,
        "fixture did not enter multi-CGU output"
    );
    let single_objects = backend_objects(&single);
    assert_eq!(single_objects.len(), 1);
    assert_eq!(
        std::fs::read(&single_objects[0]).unwrap(),
        std::fs::read(single.directory.join("forge_config.o")).unwrap(),
        "rustc's final output differs from the backend's single object"
    );
    let symbols = |run: &Run| {
        backend_objects(run)
            .into_iter()
            .flat_map(|path| {
                let bytes = std::fs::read(path).unwrap();
                object_file::File::parse(bytes.as_slice())
                    .unwrap()
                    .symbols()
                    .filter(|symbol| {
                        symbol.is_definition() && symbol.kind() == object_file::SymbolKind::Text
                    })
                    .map(|symbol| symbol.name().unwrap().to_owned())
                    .collect::<Vec<_>>()
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        symbols(&multi),
        symbols(&single),
        "object mode lost function definitions"
    );
    println!(
        "frontend dispatch: 0/1/2 lanes, no-pool fallback and multi/single objects checked, fixture={}, object-fixture={}",
        fixture.directory.display(),
        objects.directory.display()
    );
}
