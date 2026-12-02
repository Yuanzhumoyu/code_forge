//! 独立 Clang 与 Forge 在 Linux 内核上双向混链，不将裸机执行计为系统 ABI 验收。
//! FORGE_LINUX_ABI_CONFIG 指定目标、启动代码和执行命令；驱动不按架构分派。
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Tools {
    rustc: PathBuf,
    clang: PathBuf,
    linker: PathBuf,
    backend: PathBuf,
}

fn field<'a>(value: &'a toml::Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("Linux ABI 配置缺少字符串字段 {key}"))
}

fn strings(value: &toml::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(toml::Value::as_array)
        .unwrap_or_else(|| panic!("Linux ABI 配置缺少数组字段 {key}"))
        .iter()
        .map(|value| value.as_str().expect("命令参数必须为字符串").to_owned())
        .collect()
}

fn config_path(base: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_owned()
    } else {
        base.join(path)
    }
}

// 每个命令独立留存日志，排空双管道并在超时后回收进程，不遗留模拟器。
fn checked(command: &mut Command, directory: &Path, name: &str, timeout: Duration) -> Output {
    println!("Linux ABI: {name}");
    fs::write(
        directory.join(format!("{name}-command.txt")),
        format!("{command:?}\n"),
    )
    .unwrap();
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("启动 {command:?} 失败：{error}"));
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            child.kill().unwrap();
            break child.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    };
    fs::write(directory.join(format!("{name}-stdout.log")), &output.stdout).unwrap();
    fs::write(directory.join(format!("{name}-stderr.log")), &output.stderr).unwrap();
    fs::write(
        directory.join(format!("{name}-status.txt")),
        format!("{status}, timeout={timed_out}\n"),
    )
    .unwrap();
    assert!(
        !timed_out && status.success(),
        "{name} 失败：{status}，timeout={timed_out}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

// Linux 官方 newc 格式：ASCII 十六进制头和四字节边界不依赖客体端序或指针宽度。
fn initramfs(executable: &Path, archive: &Path) {
    fn append(buffer: &mut Vec<u8>, name: &str, mode: u32, data: &[u8], inode: u32) {
        let fields = [
            inode,
            mode,
            0,
            0,
            1,
            0,
            u32::try_from(data.len()).unwrap(),
            0,
            0,
            0,
            0,
            u32::try_from(name.len() + 1).unwrap(),
            0,
        ];
        buffer.extend_from_slice(b"070701");
        for field in fields {
            buffer.extend_from_slice(format!("{field:08x}").as_bytes());
        }
        buffer.extend_from_slice(name.as_bytes());
        buffer.push(0);
        while !buffer.len().is_multiple_of(4) {
            buffer.push(0);
        }
        buffer.extend_from_slice(data);
        while !buffer.len().is_multiple_of(4) {
            buffer.push(0);
        }
    }
    let mut bytes = Vec::new();
    append(
        &mut bytes,
        "init",
        0o100755,
        &fs::read(executable).unwrap(),
        1,
    );
    append(&mut bytes, "TRAILER!!!", 0, &[], 2);
    fs::write(archive, bytes).unwrap();
}

fn rust_command(
    tools: &Tools,
    target: &str,
    libraries: &forge_test_model::sysroot::TargetLibraries,
) -> Command {
    let mut command = libraries.rustc_command(&tools.rustc);
    command.args([
        "--edition=2024",
        "--crate-type=lib",
        "--emit=obj",
        "-Cpanic=abort",
        "-Coverflow-checks=off",
        "-Ccodegen-units=1",
        "-Dwarnings",
        "--target",
        target,
    ]);
    command
}

fn clang_command(
    tools: &Tools,
    target: &str,
    flags: &[String],
    level: u32,
    source: &Path,
    object: &Path,
) -> Command {
    let mut command = Command::new(&tools.clang);
    command
        // 目标工具链差异属于清单，例如浮点 ABI 与 Clang 的完整宽整数支持。
        .args(flags)
        .args([
            "-target",
            target,
            "-ffreestanding",
            "-fno-stack-protector",
            "-fno-pic",
            "-c",
        ])
        .arg(format!("-O{level}"))
        .arg(source)
        .arg("-o")
        .arg(object);
    command
}

#[test]
fn independent_clang_and_forge_execute_on_configured_linux_targets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let config_file =
        PathBuf::from(std::env::var_os("FORGE_LINUX_ABI_CONFIG").expect(
            "设置 FORGE_LINUX_ABI_CONFIG；参见 docs/guides/verification.md 的 Linux ABI 验收",
        ))
        .canonicalize()
        .unwrap();
    let base = config_file.parent().unwrap();
    let config: toml::Value = toml::from_str(&fs::read_to_string(&config_file).unwrap()).unwrap();
    let backend_name = format!(
        "{}forge_rustc{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let tools = Tools {
        rustc: std::env::var_os("RUSTC")
            .map(PathBuf::from)
            .unwrap_or_else(|| "rustc".into()),
        clang: config_path(base, field(&config, "clang")),
        linker: config_path(base, field(&config, "linker")),
        backend: config
            .get("backend")
            .and_then(toml::Value::as_str)
            .map(|path| config_path(base, path))
            .unwrap_or_else(|| root.join("target/debug").join(backend_name)),
    };
    assert!(
        tools.backend.is_file(),
        "先构建后端：{}",
        tools.backend.display()
    );
    let profiles = config
        .get("targets")
        .and_then(toml::Value::as_array)
        .expect("配置必须含 targets");
    assert!(!profiles.is_empty(), "Linux ABI 目标清单不能为空");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let output = root
        .join("target/linux-abi")
        .join(format!("{}-{stamp}", std::process::id()));
    fs::create_dir_all(&output).unwrap();
    fs::copy(&config_file, output.join("config.toml")).unwrap();
    println!("Linux ABI 证据：{}", output.display());
    let timeout = Duration::from_secs(600);
    let fixtures = root.join("crates/tools/forge-rustc/tests/fixtures/linux_abi");
    let mut accepted = 0;
    for (index, profile) in profiles.iter().enumerate() {
        let target = field(profile, "triple");
        let clang_target = profile
            .get("clang_target")
            .and_then(toml::Value::as_str)
            .unwrap_or(target);
        let clang_flags = if profile.get("clang_args").is_some() {
            strings(profile, "clang_args")
        } else {
            Vec::new()
        };
        let directory = output.join(format!("target-{index}"));
        fs::create_dir_all(&directory).unwrap();
        let cfg = checked(
            Command::new(&tools.rustc).args(["--print", "cfg", "--target", target]),
            &directory,
            "target-cfg",
            timeout,
        );
        assert!(
            String::from_utf8(cfg.stdout)
                .unwrap()
                .lines()
                .any(|line| line == "target_os=\"linux\""),
            "配置目标必须是 Linux：{target}"
        );
        // 所有目标复用同一 Cargo 入口；身份与缓存锁交给 build-std，而非每轮复制标准库。
        let libraries = forge_test_model::sysroot::build(&root, &tools.rustc, target, |command| {
            checked(command, &directory, "build-std", timeout)
        })
        .expect("Cargo 构建 Linux 客体标准库");
        let startup = config_path(base, field(profile, "startup"));
        let common = [
            ("startup", startup),
            ("runtime", fixtures.join("runtime.c")),
            ("support", fixtures.join("support.c")),
        ];
        for (name, source) in &common {
            checked(
                &mut clang_command(
                    &tools,
                    clang_target,
                    &clang_flags,
                    2,
                    source,
                    &directory.join(format!("{name}.o")),
                ),
                &directory,
                &format!("clang-{name}"),
                timeout,
            );
        }
        for level in [0, 2] {
            for forge_caller in [true, false] {
                let direction = if forge_caller {
                    "forge-caller"
                } else {
                    "forge-callee"
                };
                let case = directory.join(format!("{direction}-o{level}"));
                fs::create_dir(&case).unwrap();
                let (rust_source, c_source) = if forge_caller {
                    ("probe.rs", "library.c")
                } else {
                    ("library.rs", "probe.c")
                };
                checked(
                    rust_command(&tools, target, &libraries)
                        .arg(format!("-Copt-level={level}"))
                        .arg(format!("-Zcodegen-backend={}", tools.backend.display()))
                        .arg(fixtures.join(rust_source))
                        .arg("-o")
                        .arg(case.join("forge.o")),
                    &case,
                    "compile-forge",
                    timeout,
                );
                checked(
                    &mut clang_command(
                        &tools,
                        clang_target,
                        &clang_flags,
                        level,
                        &fixtures.join(c_source),
                        &case.join("clang.o"),
                    ),
                    &case,
                    "compile-clang",
                    timeout,
                );
                let executable = case.join("probe.elf");
                let mut link = Command::new(&tools.linker);
                link.args(["--static", "--gc-sections", "--entry=_start"])
                    .arg(case.join("forge.o"))
                    .arg(case.join("clang.o"));
                for (name, _) in &common {
                    link.arg(directory.join(format!("{name}.o")));
                }
                checked(
                    link.arg(&libraries.core.rlib)
                        .arg(&libraries.compiler_builtins.rlib)
                        .arg("-o")
                        .arg(&executable),
                    &case,
                    "link",
                    timeout,
                );
                let archive = case.join("initramfs.cpio");
                initramfs(&executable, &archive);
                let mut runner = Command::new(config_path(base, field(profile, "runner")));
                for arg in strings(profile, "runner_args") {
                    runner.arg(
                        arg.replace("{initramfs}", &archive.to_string_lossy())
                            .replace("{executable}", &executable.to_string_lossy()),
                    );
                }
                runner.current_dir(base);
                let execution = checked(
                    &mut runner,
                    &case,
                    "linux-execution",
                    Duration::from_secs(90),
                );
                let text = String::from_utf8_lossy(&execution.stdout);
                let records: Vec<_> = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| line.starts_with("FORGE_LINUX_ABI_RESULT="))
                    .collect();
                assert_eq!(
                    records,
                    ["FORGE_LINUX_ABI_RESULT=00000000"],
                    "{target} {direction} O{level}\n{text}"
                );
                let identity: Vec<_> = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| line.starts_with("FORGE_LINUX_KERNEL="))
                    .collect();
                assert_eq!(identity.len(), 1, "必须取得唯一 Linux 内核身份\n{text}");
                assert!(
                    identity[0].ends_with(&format!(" MACHINE={}", field(profile, "machine"))),
                    "实际内核架构与配置不符：{}",
                    identity[0]
                );
                fs::write(
                    case.join("accepted.txt"),
                    format!(
                        "{target} {direction} O{level}\n{}\n{}\n7 项 ABI 检查通过\n",
                        identity[0], records[0]
                    ),
                )
                .unwrap();
                accepted += 1;
            }
        }
    }
    assert_eq!(accepted, profiles.len() * 4);
    println!(
        "Linux ABI：{accepted} 次系统执行、{} 项独立混链检查全部通过",
        accepted * 7
    );
}
