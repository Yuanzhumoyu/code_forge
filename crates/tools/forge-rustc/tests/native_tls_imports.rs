//! 同一组独立 LLVM 夹具在本机或配置的 Linux 内核中验收原生 TLS 声明。
use std::path::Path;
use std::process::Command;

#[test]
fn llvm_provider_and_forge_native_tls_declarations_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let python = forge_test_model::tools::find_program("FORGE_TEST_PYTHON", "python")
        .expect("原生 TLS 验收需要 Python 3.11+；请配置 FORGE_TEST_PYTHON 或 PATH");
    // 编译矩阵和执行验收只有一个实现，避免跨宿主入口与原生测试逐渐分叉。
    // 执行器必须核对全部内部测试；外层 libtest 通过不能代替客体实际执行。
    let output = Command::new(python)
        .current_dir(root)
        .args(["-B", "verification/native_tls_imports.py"])
        .output()
        .expect("启动原生 TLS 验收");
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "原生 TLS 验收失败：{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
