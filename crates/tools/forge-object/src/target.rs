//! 对象目标由共享模型拥有；工具层只将格式投影为自己的重定位表键。
pub use forge_object_model::*;

pub(crate) fn link_format(format: BinaryFormat) -> Option<forge_abi_model::LinkFormat> {
    match format {
        BinaryFormat::Coff => Some(forge_abi_model::LinkFormat::Coff),
        BinaryFormat::Elf => Some(forge_abi_model::LinkFormat::Elf),
        BinaryFormat::MachO => Some(forge_abi_model::LinkFormat::MachO),
        _ => None,
    }
}
