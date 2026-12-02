//! 只有 Apple Silicon 宿主能运行本契约；交叉链接不能替代 dyld 的实际调用。
use std::{fs, path::Path, process::Command};

// 保存实际命令、状态和双通道，SDK、签名或装载失败都必须使测试失败。
fn checked(dir: &Path, program: &Path, args: &[&str], tag: &str) {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir).args(args);
    // 不允许测试进程继承的 dyld 覆盖路径替换本次链接的提供者或消费者。
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("DYLD_") {
            cmd.env_remove(k);
        }
    }
    let out = cmd.output().unwrap();
    let report = format!(
        "{program:?} {args:?}\n{}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    fs::write(dir.join(format!("{tag}.log")), &report).unwrap();
    assert!(out.status.success(), "{report}");
}

pub(super) fn execute(parent: &Path, level: &str, object: &str) {
    let dir = parent.join(format!("sdk-{level}"));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("client.c"), include_bytes!("client.c")).unwrap();
    fs::copy(parent.join("provider.o"), dir.join("provider.o")).unwrap();
    fs::copy(parent.join(object), dir.join("consumer.o")).unwrap();
    // 通过 SDK 驱动链接 libSystem 并生成可装载签名。库名使用 @rpath，
    // 客户端的 @loader_path 指向该优化档单独的输出目录，不依赖当前工作目录找库。
    let clang = |args: &[&str], tag| {
        let prefix = ["--sdk", "macosx", "clang", "-arch", "arm64"];
        checked(&dir, Path::new("xcrun"), &[&prefix[..], args].concat(), tag);
    };
    clang(
        &[
            "-dynamiclib",
            "provider.o",
            "-Wl,-install_name,@rpath/libprovider.dylib",
            "-o",
            "libprovider.dylib",
        ],
        "sdk-provider",
    );
    clang(
        &[
            "-dynamiclib",
            "consumer.o",
            "libprovider.dylib",
            "-Wl,-install_name,@rpath/libconsumer.dylib",
            "-o",
            "libconsumer.dylib",
        ],
        "sdk-consumer",
    );
    clang(
        &[
            "-std=c17",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "client.c",
            "libconsumer.dylib",
            "libprovider.dylib",
            "-Wl,-rpath,@loader_path",
            "-o",
            "client",
        ],
        "sdk-client",
    );
    // 只执行当前绝对路径下刚链接的客户端，不经 PATH 查找。
    let client = dir.canonicalize().unwrap().join("client");
    checked(&dir, &client, &[], "native-client");
}
