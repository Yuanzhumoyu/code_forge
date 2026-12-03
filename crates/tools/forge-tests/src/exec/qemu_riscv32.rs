//! 真实 RV32 系统执行入口：只接受完整 ELF32，不复用 RV64 启动代码或返回寄存器。
use object::Object as _;
use std::path::PathBuf;
use std::process::Command;

pub fn qemu_riscv32_path() -> Option<PathBuf> {
    forge_test_model::tools::find_program("QEMU_RISCV32", "qemu-system-riscv32")
}

/// 镜像由独立工具链完成链接；启动壳负责输出版本化结果，接收和进程预算共用已有通道。
pub fn exec_elf(elf: &[u8]) -> Result<u64, String> {
    let file = object::File::parse(elf).map_err(|e| format!("RV32 ELF: {e}"))?;
    if file.format() != object::BinaryFormat::Elf
        || file.architecture() != object::Architecture::Riscv32
    {
        return Err("RV32 执行入口要求真实 RISC-V ELF32".into());
    }
    let _guard = super::qemu_serialize();
    let qemu = qemu_riscv32_path().ok_or("设置 QEMU_RISCV32 或将 qemu-system-riscv32 加入 PATH")?;
    super::guest_result::run(
        elf,
        |path| {
            let mut command = Command::new(&qemu);
            command
                .args(["-M", "virt", "-cpu", "rv32", "-bios", "none", "-kernel"])
                .arg(path)
                .args(["-display", "none", "-monitor", "none", "-serial", "stdio"]);
            command
        },
        super::guest_result::timeout(),
    )
}
