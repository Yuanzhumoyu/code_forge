//! Mach-O 合成独立拥有原始目录和布局，不通过通用重定位迭代器丢失配对或 scattered。
//! 参考 LLVM 21.1.0 MachObjectWriter 与 LLD MachO/InputFiles 的地址和符号语义。

use forge_ir::IrError;
use object::write::macho::{MachHeader, Nlist, SectionHeader, SegmentCommand};

use super::error;

mod aliases;
mod atoms;
mod indirect;
mod input;
mod literals;
mod metadata;
mod output;
mod records;
mod relocation;
mod stabs;
mod symbols;
mod unwind;

#[derive(Clone)]
struct Section {
    header: SectionHeader,
    data: Vec<u8>,
    relocations: Vec<Record>,
    indirect: Option<indirect::Slots>,
}

#[derive(Clone, Copy)]
enum Record {
    Plain(object::macho::RelocationInfo),
    Scattered(object::macho::ScatteredRelocationInfo),
}

#[derive(Clone)]
struct Symbol {
    name: Vec<u8>,
    raw: Nlist,
    alias: Option<aliases::Alias>,
}

#[derive(Clone)]
struct Input {
    header: MachHeader,
    segment: SegmentCommand,
    sections: Vec<Section>,
    symbols: Vec<Symbol>,
    stabs: stabs::Directory,
    metadata: metadata::Directory,
    is_64: bool,
}

pub(super) fn compose(config: &crate::TargetConfig, bytes: &[&[u8]]) -> Result<Vec<u8>, IrError> {
    // 未显式指定 subtype 时也有 writer 的目标默认值；以无载荷目标对象
    // 解析得到同一份完整契约，避免让常规 TargetConfig::new 无法合成自身产物。
    let target = crate::TargetConfig::from_object(&config.to_object()?)?;
    let config = &target;
    let mut inputs = bytes
        .iter()
        .map(|bytes| input::read(config, bytes))
        .collect::<Result<Vec<_>, _>>()?;
    aliases::resolve(&mut inputs)?;
    let is_64 = inputs[0].is_64;
    let maxprot = inputs[0].segment.maxprot;
    let initprot = inputs[0].segment.initprot;
    for input in &mut inputs {
        if input.is_64 != is_64
            || input.segment.maxprot != maxprot
            || input.segment.initprot != initprot
        {
            return Err(error(
                "incompatible Mach-O segment protection or address width",
            ));
        }
        records::validate(input)?;
        indirect::normalize(config.endianness(), input)?;
        records::validate(input)?;
    }
    let encoder = object::write::macho::Encoder::new(config.endianness(), is_64);
    // 先分配全部输出段地址；重定位字段和 n_value 随后都使用同一份地址目录。
    let unwind = unwind::Directory::prepare(config, &mut inputs)?;
    let atoms = atoms::Plan::new(config, &mut inputs, &unwind)?;
    let mut output = atoms.compact(&inputs)?;
    metadata::compact(&mut output, &atoms)?;
    indirect::compact(&mut output, &atoms)?;
    let layout = output::Layout::new(encoder, config, &output)?;
    let (mut symbols, mut maps, mut groups) = symbols::plan(&inputs, &layout, &atoms)?;
    stabs::append(
        &inputs,
        &layout,
        &atoms,
        &mut symbols,
        &mut maps,
        &mut groups,
    )?;
    let indirect = indirect::plan(&mut output, &maps)?;
    for (input, file) in output.iter_mut().enumerate() {
        relocation::rebase(
            config.endianness(),
            &inputs[input],
            file,
            input,
            &atoms,
            &layout.sections,
            &maps[input],
        )?;
    }
    output::write(encoder, config, &output, layout, symbols, groups, &indirect)
}
