//! 生成码金标验证已审查的字节基线；语义修复可以更新基线，更新本身不属于验收。
//!
//! 这套夹具检查已审查的标量输出。字节差异需要解释并补行为回归；
//! 必须修复的语义错误不受旧字节约束，更新之后还须独立执行验证。
//!
//! ## 为什么只收标量用例
//!
//! 后端的宽向量能力是"谱申报档位 ∩ 宿主 CPU 能力"（`wide_vector_bytes()`）——向量
//! 用例的字节会随跑测试的机器变化。金标只收宿主无关的标量形态：整数/浮点算术、
//! 分支、多参数（迫使溢出）、直接调用。
//!
//! **约定显式钉死**：夹具按 ISA 指定 `SysV64`／`Aapcs64`／`LP64D`（见 `check_isa`
//! 调用处）。缺省的 `c` 别名按宿主解析——Windows 上 x86 解析成 win64，会让字节
//! 基线随跑测试的机器变化（Linux CI 与 Windows 开发机的 prologue 不同）。
//!
//! ## 更新夹具
//!
//! ```text
//! FORGE_UPDATE_GOLDEN=1 cargo test -p forge-codegen --test golden_codegen
//! ```
//!
//! 只允许在**确认字节差异有理由**时使用；更新后必须人工 review `tests/fixtures/golden/`。

use std::collections::BTreeMap;
use std::path::PathBuf;

use forge_codegen as backend;
use forge_codegen::machine::target::TargetMachine;
use forge_ir as ir;

#[path = "common/golden_cases.rs"]
mod golden_cases;
use golden_cases::{CASES, code_for};

fn fixture_path(isa: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/golden")
        .join(format!("{isa}.txt"))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn actual_for<M: TargetMachine + Clone>(tm: M, conv: ir::CallConvId) -> BTreeMap<String, String> {
    CASES
        .iter()
        .map(|case| {
            (
                (*case).to_string(),
                to_hex(&code_for(tm.clone(), case, conv.clone())),
            )
        })
        .collect()
}

#[path = "common/golden_fixture.rs"]
mod golden_fixture;

fn check_isa<M: TargetMachine + Clone>(
    isa: &str,
    tm: M,
    conv: ir::CallConvId,
) -> forge_test_model::Outcome {
    golden_fixture::verify(
        &fixture_path(isa),
        &actual_for(tm, conv),
        std::env::var("FORGE_UPDATE_GOLDEN").as_deref() == Ok("1"),
    )
}

/// 金标用宿主无关的显式约定：x86 钉 System V，避免 Windows 宿主的 `c`
/// 别名解析成 win64 而让字节基线随跑测试的机器变化（arm64/riscv64 的
/// AAPCS64／LP64D 在两种宿主上本就同一份）。
fn sysv64() -> ir::CallConvId {
    ir::CallConvId::Builtin(ir::ConvName::SysV64)
}

fn aapcs64() -> ir::CallConvId {
    ir::CallConvId::Builtin(ir::ConvName::Aapcs64)
}

fn lp64d() -> ir::CallConvId {
    ir::CallConvId::Builtin(ir::ConvName::Lp64d)
}

#[test]
fn golden_x86() {
    forge_test_model::report_test("golden_x86", || {
        check_isa("x86", forge_codegen::x86::TargetMachine::new(), sysv64())
    });
}

#[test]
fn golden_arm64() {
    forge_test_model::report_test("golden_arm64", || {
        check_isa(
            "arm64",
            forge_codegen::arm64::TargetMachine::new(),
            aapcs64(),
        )
    });
}

#[test]
fn golden_riscv64() {
    forge_test_model::report_test("golden_riscv64", || {
        check_isa(
            "riscv64",
            forge_codegen::riscv64::TargetMachine::new(),
            lp64d(),
        )
    });
}
