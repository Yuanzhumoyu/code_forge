//! 各夹具显式提供汇编器和执行通道；缺工具及缺语料不能使执行档通过。
use forge_tests::asm::{
    self,
    exec::{self, Channel},
    targets::AssemblyTarget,
};
use forge_tests::exec::executor::{NativeExecutor, QemuAarch64Executor, QemuRiscv64Executor};
#[path = "common/asm_targets.rs"]
mod asm_targets;

fn check(name: &str, target: &dyn AssemblyTarget, channel: Channel<'_>) {
    let path = asm::corpus_root().join("exec").join(name);
    let programs = exec::load_programs(&path).expect("执行语料必须存在且有效");
    let report = exec::run_suite(&format!("asm-{name}"), target, &channel, &programs).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    let counts = report.counts();
    assert_eq!(
        counts.executed,
        programs.len(),
        "汇编执行未完成：{report:?}"
    );
}

#[test]
fn x86_programs_execute() {
    let channel = if cfg!(all(windows, target_arch = "x86_64")) {
        Channel::Available(&NativeExecutor)
    } else {
        Channel::Unavailable("本语料要求 Windows x64 ABI 的本机执行通道")
    };
    check("x86", asm_targets::x86().as_ref(), channel);
}

#[test]
fn riscv64_programs_execute() {
    let channel = if forge_tests::exec::qemu::qemu_riscv64_path().is_some() {
        Channel::Available(&QemuRiscv64Executor)
    } else {
        Channel::Unavailable("未找到 QEMU riscv64")
    };
    check("riscv64", asm_targets::riscv64().as_ref(), channel);
}

#[test]
fn aarch64_programs_execute() {
    let channel = if forge_tests::exec::qemu_aarch64::qemu_aarch64_path().is_some() {
        Channel::Available(&QemuAarch64Executor)
    } else {
        Channel::Unavailable("未找到 QEMU aarch64")
    };
    check("aarch64", asm_targets::aarch64().as_ref(), channel);
}
