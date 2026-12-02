//! 捕获本 crate 的实际编译目标；交叉编译时必须读取 TARGET，而不是构建机 HOST。
fn main() {
    println!("cargo:rerun-if-env-changed=TARGET");
    let target = std::env::var("TARGET").expect("Cargo must provide the runtime build target");
    assert!(!target.trim().is_empty(), "runtime build target is empty");
    println!("cargo:rustc-env=FORGE_RUNTIME_TARGET={target}");
}
