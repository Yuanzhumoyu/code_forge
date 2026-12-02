//! cargo-forge 集成测试（cli_tests）：临时目录真实调用 cargo-forge.exe，
//! 编译→运行 forge no_std 程序并校验退出码。
//!
//! 用例（规格 §tests/cli_tests.rs）：
//! ① 最小 no_std cargo 工程 `cargo-forge run`（主路径：cargo 模式 build-std）→ exit 42
//! ② `--file` 单文件模式编译运行（同 42 模板）→ exit 42
//! ③ `--alloc` 单文件模式（Vec push 求和，sysroot alloc rlib 直链）→ exit 6
//! ④ `--debuginfo 2` 编译（产物存在 + 可运行）→ exit 42
//! ⑤ `--codegen-units 4 --threads 4`（-Zthreads 注入）→ exit 42
//! ⑥ `init` 后**裸 `cargo build`**（不设任何 forge env，仅 RUSTUP_HOME 需要）→ 成功 + exit 42
//!
//! 前置：backend dll（FORGE_RUSTC_DLL / 仓库 target/debug/forge_rustc.dll）。
//! dll 缺失 → 每条用例记录 SKIP，正式 gate 据此判定缺测；先构建后端再运行。
//! 每条失败打印完整 stdout/stderr。
//!
//! 说明：每条用例独立临时目录 → cargo 模式 build-std 冷启动 ≈ 30s；时间上限
//! 放宽到 300s（规格的 30s 上限与实测冷启动相悖，见实现报告）。串行跑
//! （--test-threads=1）避免并发 cargo 争抢。
#[macro_use]
#[path = "../../../../verification/fixtures/allocator_source.rs"]
mod allocator_source;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

static DIR_SEQ: AtomicU32 = AtomicU32::new(0);

/// 每个用例的独立夹具目录：**仓库 `target/cli-tests/<tag>_<pid>_<seq>`**。
///
/// 为什么不用 `%TEMP%`：夹具会在里面 `cargo build`（`-Zbuild-std` 编 `core`），而系统临时
/// 目录**在工作区之外** ⇒ 带沙箱的环境写不进去（实测：`failed to write to
/// C:\Users\…\AppData\Local\Temp\dsh-…/target/debug/build/core-…/output`）。
/// 本仓 CLAUDE.md 的「生成物落盘」早就规定生成物一律进 `target/`——夹具目录也遵守同一条，
/// 于是它既是沙箱内可写，也随 `target/` 一起被清理，不污染工作区。
fn tmpdir(tag: &str) -> PathBuf {
    let base = repo_root().join("target").join("cli-tests");
    // 原始失败证据跨重跑保留；进程号复用时继续找新的独占目录。
    std::fs::create_dir_all(&base).expect("create fixture root");
    loop {
        let dir = base.join(format!(
            "{}_{}_{}",
            tag,
            std::process::id(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("create fixture {}: {error}", dir.display()),
        }
    }
}

/// 被测工具（cargo test 构建产物）。
fn tool() -> &'static str {
    env!("CARGO_BIN_EXE_cargo-forge")
}

/// 仓库根：从 CARGO_MANIFEST_DIR（crates/tools/cargo-forge，成员包）向上逐级
/// 找含 Cargo.toml + tools/forge-rustc-wrapper 的目录（判据与工具 env.rs 一致；
/// 用 parent() 链保持路径无 ".." 组件，join("..") 会污染断言字符串）。
fn repo_root() -> PathBuf {
    fn marker(d: &Path) -> bool {
        d.join("Cargo.toml").is_file()
            && d.join("tools")
                .join("forge-rustc-wrapper")
                .join("Cargo.toml")
                .is_file()
    }
    let mut dir = Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();
    for _ in 0..6 {
        if marker(&dir) {
            return dir;
        }
        dir = dir.parent().expect("manifest ancestor").to_path_buf();
    }
    panic!("未找到仓库根（无 tools/forge-rustc-wrapper 特征）");
}

/// backend dll：FORGE_RUSTC_DLL > 仓库 target/debug。
fn backend_dll_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FORGE_RUSTC_DLL") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let p = repo_root()
        .join("target")
        .join("debug")
        .join("forge_rustc.dll");
    p.is_file().then_some(p)
}

/// CARGO_HOME：同样的重定向（→ 仓库 `target/cargo-home`）。
///
/// **为什么必须有**：夹具工程要 `cargo build`，而默认 `~/.cargo` 在带沙箱/受限权限的
/// 环境里**建不了解包目录**（实测：`failed to create directory
/// C:\Users\…\.cargo\registry\src\mirrors.ustc.edu.cn-…\getopts-0.2.24`）⇒
/// `workspace` 门禁步骤整步红，而这与代码无关。本仓 CLAUDE.md 的"生成物落盘"一节
/// 早就规定 cargo 包缓存放 `target/cargo-home`——这里让**夹具子进程**也遵守同一条。
/// CARGO_HOME：**无条件**重定向到仓库 `target/cargo-home`（存在时）。
///
/// **为什么必须是"无条件"**：`cargo test` 会给测试进程设 `CARGO_HOME=<用户全局缓存>`
/// （本机 = `C:\Users\<user>\.cargo`），于是只判"未设才重定向"根本不会生效；而夹具工程
/// 要 `cargo build`，解包 `getopts` 时往那个全局目录建子目录**被沙箱拒绝**
/// （实测：`failed to create directory C:\Users\…\.cargo\registry\src\…\getopts-0.2.24`）
/// ⇒ `workspace` 门禁整步红，与代码无关。
///
/// 夹具是**测试**：它不该依赖、也不该写宿主的全局缓存（本仓 CLAUDE.md「生成物落盘」
/// 早就规定 cargo 包缓存放 `target/cargo-home`）。这里让夹具子进程遵守同一条。
///
/// **镜像源声明也要播种**：cache/index 按 registry 源哈希分目录；本机
/// `~/.cargo/config.toml` 有 `[source.crates-io] replace-with = 'ustc'`，缓存在
/// `mirrors.ustc…` 下。`target/cargo-home` 没有 config.toml 时子进程按 crates.io 解析，
/// 离线报 `no matching package named …`（实测：`rustc-literal-escaper`）。
fn ensure_cargo_home(cmd: &mut Command) {
    let redirect = repo_root().join("target").join("cargo-home");
    if redirect.is_dir() {
        seed_cargo_home_config(&redirect);
        cmd.env("CARGO_HOME", &redirect);
    }
}

/// 把真实 `CARGO_HOME`（或 `%USERPROFILE%\.cargo`）的 `config.toml` 复制到重定向目录
/// （只补缺、不覆盖；没有源配置时静默跳过——CI 用默认 crates.io，本来就是对的）。
fn seed_cargo_home_config(redirect: &std::path::Path) {
    let dst = redirect.join("config.toml");
    if dst.is_file() {
        return;
    }
    let src = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("config.toml"))
        .filter(|p| p.is_file())
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|p| std::path::Path::new(&p).join(".cargo").join("config.toml"))
                .filter(|p| p.is_file())
        });
    if let Some(src) = src
        && src != dst
        && let Ok(bytes) = std::fs::read(&src)
    {
        let _ = std::fs::write(&dst, bytes);
    }
}

/// rust-src 组件就绪？init 的裸 `cargo build` 走 -Zbuild-std=core，
/// 必须使用根工具链声明的 rust-src，不能只凭后端 DLL 存在判定前置齐全。
/// 探测 sysroot 下 src/rust/library/core（存在即组件已装）。
fn rust_src_ready() -> bool {
    let out = std::process::Command::new("rustc")
        .arg("--print")
        .arg("sysroot")
        .output();
    let Ok(o) = out else { return false };
    if !o.status.success() {
        return false;
    }
    let sysroot = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim().to_string());
    sysroot
        .join("lib")
        .join("rustlib")
        .join("src")
        .join("rust")
        .join("library")
        .join("core")
        .is_dir()
}

/// dll/环境缺失 → None（调用方记录 SKIP）。作为主 workspace 成员，cli_tests
/// 会进入 `cargo test --workspace` 门禁：绝不在此尝试漫长的 backend 构建
/// （forge-rustc 需 rustc-dev 且冷构建数分钟），只提示先构建。
/// 条件 = backend dll 存在 **且** rust-src 组件可用（cargo 模式 build-std 与
/// init 裸 cargo build 都依赖它）。缺失时明确记录 SKIP，正式门禁据此判定缺测。
fn ensure_backend_dll() -> Option<()> {
    if backend_dll_path().is_none() {
        eprintln!(
            "[cli_tests] SKIP: backend dll 缺失（FORGE_RUSTC_DLL 或 \
             <repo>\\target\\debug\\forge_rustc.dll）——先 `cargo build -p forge-rustc` \
             或 `cargo-forge backend` 构建后端后再跑本测试"
        );
        return None;
    }
    // 产物身份由前置 cargo build 的原生依赖指纹核对，不能用源码目录的最新 mtime
    // 代替构建身份：测试变化不影响 DLL，依赖变化也不一定修改本 crate 的时间戳。
    // 调用方必须先构建后端；实际加载、编译和执行错误由下方工作流断言报告。
    if !rust_src_ready() {
        eprintln!(
            "[cli_tests] SKIP: rust-src 组件不可用（cargo/init 的 -Zbuild-std 需要）——\
             按根工具链配置安装组件后重跑"
        );
        return None;
    }
    Some(())
}

/// 带超时运行（返回前最多等 timeout_s；超时 kill 并 panic）。
fn run_with_timeout(cmd: &mut Command, timeout_s: u64) -> Output {
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => panic!("spawn 失败: {e}"),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_s);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("命令超时（>{timeout_s}s）: {cmd:?}");
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => panic!("wait 失败: {e}"),
        }
    }
    child.wait_with_output().expect("collect output")
}

/// 运行 cargo-forge（cwd=proj；-- 后为子命令 args）。
/// 使用 CLI 的根配置缺省值，避免测试注入正确渠道掩盖实际默认值错误。
fn run_tool(args: &[&str], proj: Option<&Path>, timeout_s: u64) -> Output {
    let mut cmd = Command::new(tool());
    // 测试必须用项目自己的 target/debug 产物；外层门禁的 CARGO_TARGET_DIR
    // 若被继承会把产物写到别处，导致“构建成功但找不到 exe”。
    cmd.env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR");
    cmd.args(args);
    if let Some(p) = proj {
        cmd.current_dir(p);
    }
    ensure_cargo_home(&mut cmd);
    run_with_timeout(&mut cmd, timeout_s)
}

/// 失败时打印完整输出 + 断言退出码。
fn assert_ok(out: &Output, what: &str) {
    if !out.status.success() {
        let so = String::from_utf8_lossy(&out.stdout);
        let se = String::from_utf8_lossy(&out.stderr);
        panic!(
            "{what} 失败（exit {:?}）\n--- stdout ---\n{so}\n--- stderr ---\n{se}",
            out.status.code()
        );
    }
}

fn assert_exit(out: &Output, want: i32, what: &str) {
    let code = out.status.code().unwrap_or(-1);
    if code != want {
        let so = String::from_utf8_lossy(&out.stdout);
        let se = String::from_utf8_lossy(&out.stderr);
        panic!("{what} 期望 exit={want}，实际 {code}\n--- stdout ---\n{so}\n--- stderr ---\n{se}");
    }
}

#[test]
fn cli_abnormal_process_exit_is_failure() {
    // 独立构造操作系统的崩溃退出状态，证明运行失败不会被当作夹具通过。
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(0xc0000005)
    };
    #[cfg(unix)]
    let status = {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(11)
    };
    let out = Output {
        status,
        stdout: b"fixture output".to_vec(),
        stderr: b"fixture crash".to_vec(),
    };
    let failure = std::panic::catch_unwind(|| assert_exit(&out, 6, "alloc 崩溃"))
        .expect_err("异常退出必须使测试失败");
    let diagnostic = failure.downcast_ref::<String>().expect("完整失败诊断");
    assert!(diagnostic.contains("fixture output"));
    assert!(diagnostic.contains("fixture crash"));
}

/// README「标准入口模板」：main 返回值 = 进程退出码。
const MAIN_42: &str = r#"#![no_std]
#![no_main]

#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    42
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
"#;

/// 最小 no_std cargo 工程（panic=abort dev+release；独立 workspace）。
fn write_mini_project(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir.join("src")).expect("mkdir src");
    std::fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [workspace]\n\n[profile.dev]\npanic = \"abort\"\n\n[profile.release]\npanic = \"abort\"\n"
        ),
    )
    .expect("write Cargo.toml");
    std::fs::write(dir.join("src").join("main.rs"), body).expect("write main.rs");
}

fn write_file(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).expect("write source");
    p
}

// ── 前置：dll 存在性（一次性 SKIP 门）──────────────────────────────
// 每条用例只检查前置，不在测试内部自动构建；缺失时记录可追踪的 SKIP。

#[test]
fn cli_cargo_mode_run_mini_project() {
    let Some(()) = ensure_backend_dll() else {
        eprintln!("SKIP: backend 或 rust-src 前置未满足——测试 ① 跳过");
        return;
    };
    let dir = tmpdir("mini_cargo");
    write_mini_project(&dir, "miniforge", MAIN_42);

    // ① cargo 模式主路径：run 子命令 = build（build-std）+ 运行
    let out = run_tool(&["run"], Some(&dir), 300);
    assert_exit(&out, 42, "① cargo 模式 run");
    assert!(
        dir.join("target")
            .join("debug")
            .join("miniforge.exe")
            .is_file(),
        "① 产物 exe 应存在: target\\debug\\miniforge.exe"
    );
}

#[test]
fn cli_file_mode_run() {
    let Some(()) = ensure_backend_dll() else {
        eprintln!("SKIP: backend dll 缺失——测试 ② 跳过");
        return;
    };
    let dir = tmpdir("file42");
    let src = write_file(&dir, "hello.rs", MAIN_42);

    // ② 单文件模式：裸 rustc（免 build-std），run 尾参给 exe
    let out = run_tool(&["run", "--file", src.to_str().unwrap()], Some(&dir), 120);
    assert_exit(&out, 42, "② --file run");
}

#[test]
fn cli_file_mode_alloc() {
    let Some(()) = ensure_backend_dll() else {
        eprintln!("SKIP: backend dll 缺失——测试 ③ 跳过");
        return;
    };
    let dir = tmpdir("filealloc");
    // ③ --alloc：Vec push 求和。单文件模式 sysroot alloc rlib 直链，
    // 不需要 build-std（免 -Zshare-generics 的双份符号问题）
    let src = write_file(
        &dir,
        "alloc_sum.rs",
        concat!(
            "#![no_std]\n#![no_main]\n",
            allocator_source!(
                plain,
                0,
                r#"#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    // 显式从容量 1 开始，使三个 push 必须覆盖重新分配和非重叠复制。
    let mut v = alloc::vec::Vec::with_capacity(1);
    v.push(1);
    v.push(2);
    v.push(3);
    (v[0] + v[1] + v[2]) as i32 // 6
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
"#
            )
        ),
    );
    let out = run_tool(
        &["run", "--file", src.to_str().unwrap(), "--alloc"],
        Some(&dir),
        120,
    );
    // 必须取得本次产物的真实退出码；崩溃、超时和历史成功记录均不能代替执行。
    assert_exit(&out, 6, "③ --alloc run");
}

#[test]
fn cli_debuginfo_build() {
    let Some(()) = ensure_backend_dll() else {
        eprintln!("SKIP: backend dll 缺失——测试 ④ 跳过");
        return;
    };
    let dir = tmpdir("dbginfo");
    let src = write_file(&dir, "dbg.rs", MAIN_42);

    // ④ --debuginfo 2：编译成功 + 产物存在即可（不必断言 dwarf）；顺带运行
    let out = run_tool(
        &["build", "--file", src.to_str().unwrap(), "--debuginfo", "2"],
        Some(&dir),
        120,
    );
    assert_ok(&out, "④ --debuginfo 2 编译");
    let exe = dir.join("dbg.exe");
    assert!(exe.is_file(), "④ 产物 exe 应存在: dbg.exe");
    let run = Command::new(&exe).status().expect("run dbg.exe");
    assert_eq!(run.code(), Some(42), "④ dbg.exe exit 应 42");
}

#[test]
fn cli_codegen_units_threads() {
    let Some(()) = ensure_backend_dll() else {
        eprintln!("SKIP: backend dll 缺失——测试 ⑤ 跳过");
        return;
    };
    let dir = tmpdir("cgu_threads");
    let src = write_file(&dir, "cg.rs", MAIN_42);

    // ⑤ -Ccodegen-units=4 + -Zthreads=4（RUSTFLAGS/rustc 参数注入路径）
    let out = run_tool(
        &[
            "run",
            "--file",
            src.to_str().unwrap(),
            "--codegen-units",
            "4",
            "--threads",
            "4",
        ],
        Some(&dir),
        120,
    );
    assert_exit(&out, 42, "⑤ --codegen-units 4 --threads 4 run");
}

#[test]
fn cli_init_then_bare_cargo_build() {
    let Some(()) = ensure_backend_dll() else {
        eprintln!("SKIP: backend dll 缺失——测试 ⑥ 跳过");
        return;
    };
    let dir = tmpdir("init_bare");
    write_mini_project(&dir, "initmini", MAIN_42);

    // ⑥ init：写 .cargo/config.toml + rust-toolchain.toml
    let out = run_tool(&["init"], Some(&dir), 60);
    assert_ok(&out, "⑥ init");

    let cfg = std::fs::read_to_string(dir.join(".cargo").join("config.toml")).expect("config.toml");
    let dll = backend_dll_path().expect("dll").display().to_string();
    assert!(
        cfg.contains(&format!("-Zcodegen-backend={}", dll.replace('\\', "\\\\"))),
        "⑥ config 应含 codegen-backend 绝对路径"
    );
    assert!(
        cfg.contains("rustc-wrapper ="),
        "⑥ config 应含 rustc-wrapper"
    );
    assert!(
        cfg.contains("build-std = [\"core\"]"),
        "⑥ config 应含 build-std core"
    );
    let tc = std::fs::read_to_string(dir.join("rust-toolchain.toml")).expect("rust-toolchain.toml");
    let generated: toml::Value = toml::from_str(&tc).expect("init 工具链配置");
    let expected: toml::Value =
        toml::from_str(include_str!("../../../../rust-toolchain.toml")).expect("根工具链配置");
    assert_eq!(generated, expected, "init 必须保留固定渠道及完整组件");

    // 幂等：重跑 init 不应备份/报错
    let out2 = run_tool(&["init"], Some(&dir), 60);
    assert_ok(&out2, "⑥ init 幂等重跑");

    // 裸 `cargo build`：无 RUSTFLAGS/RUSTC_WRAPPER/env（仅 RUSTUP_HOME/CARGO_HOME 若需要）
    let mut cmd = Command::new("cargo");
    cmd.arg("build").current_dir(&dir);
    cmd.env_remove("RUSTFLAGS")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR");
    ensure_cargo_home(&mut cmd);
    let out = run_with_timeout(&mut cmd, 300);
    assert_ok(&out, "⑥ 裸 cargo build");

    let exe = dir.join("target").join("debug").join("initmini.exe");
    assert!(exe.is_file(), "⑥ 产物应存在: target\\debug\\initmini.exe");
    let run = Command::new(&exe).status().expect("run initmini.exe");
    assert_eq!(run.code(), Some(42), "⑥ 裸 cargo build 产物 exit 应 42");
}
