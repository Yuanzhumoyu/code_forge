//! 仅限真实 Apple Silicon：系统 SDK 链接对象对，dyld 启动独立客户端；不调用模拟器。
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn suite() -> PathBuf {
    let base = std::env::var_os("FORGE_PACKED_SDK_RESULT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")));
    fs::create_dir_all(&base).unwrap();
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let run = base.join(format!("darwin-packed-sdk-{}-{id}", std::process::id()));
    fs::create_dir(&run).unwrap();
    run.canonicalize().unwrap()
}

fn invoke(directory: &Path, label: &str, program: &Path, args: &[&str], code: i32) -> Output {
    // 分别保存原始输出和退出状态；错误退出或信号不能算作负例通过。
    fs::write(
        directory.join(format!("{label}.command")),
        format!("{program:?} {args:?}\n"),
    )
    .unwrap();
    let out = Command::new(program)
        .current_dir(directory)
        .args(args)
        .output()
        .unwrap();
    fs::write(directory.join(format!("{label}.stdout")), &out.stdout).unwrap();
    fs::write(directory.join(format!("{label}.stderr")), &out.stderr).unwrap();
    fs::write(
        directory.join(format!("{label}.status")),
        format!("{}\n", out.status),
    )
    .unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{label}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

pub(super) fn verify(suite: &Path, name: &str, objects: &Path, expected: u64) {
    let directory = suite.join(name);
    fs::create_dir(&directory).unwrap();
    // 保留刚由本次测试产生且已核对过机器码的同一对对象，不取历史缓存。
    for f in [
        "native.o",
        "forge.o",
        "native.c",
        "native-layout.ll",
        "clang-identity.txt",
    ] {
        fs::copy(objects.join(f), directory.join(f)).unwrap();
    }
    fs::write(
        directory.join("client.c"),
        include_str!("../fixtures/darwin-packed-client.c"),
    )
    .unwrap();
    let host = invoke(&directory, "host", Path::new("/usr/bin/uname"), &["-sm"], 0);
    assert_eq!(host.stdout, b"Darwin arm64\n");
    let xcrun = Path::new("/usr/bin/xcrun");
    let sdk = invoke(
        &directory,
        "sdk",
        xcrun,
        &["--sdk", "macosx", "--show-sdk-path"],
        0,
    );
    let sdk = std::str::from_utf8(&sdk.stdout).unwrap().trim();
    assert!(Path::new(sdk).is_absolute() && Path::new(sdk).is_dir());
    invoke(
        &directory,
        "sdk-link",
        xcrun,
        &[
            "--sdk",
            "macosx",
            "clang",
            "-arch",
            "arm64",
            "-isysroot",
            sdk,
            "client.c",
            "native.o",
            "forge.o",
            "-o",
            "client",
        ],
        0,
    );
    let client = directory.join("client");
    let actual = format!("{expected:016x}\n");
    // 两次使用同一文件：只翻转最高位的预期必须恰好退出 1；低字或进程退出码不能充当返回值。
    for (label, oracle, code) in [
        ("matched", expected, 0),
        ("high-bit-mismatch", expected ^ (1 << 63), 1),
    ] {
        let out = invoke(
            &directory,
            label,
            &client,
            &[&format!("{oracle:016x}")],
            code,
        );
        assert_eq!(out.stdout, actual.as_bytes(), "{name}/{label}");
    }
}
