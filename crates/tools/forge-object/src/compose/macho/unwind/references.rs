//! 原始地址与外部定义共用身份目录；跨输入的数值地址不能混入当前输入的段空间。
use super::{Encoding, Input, Reader, Record, Target, error};
use forge_ir::IrError;
use object::{Endianness, macho};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Location {
    pub input: usize,
    pub target: Target,
}

pub(super) struct References<'a> {
    inputs: &'a [Input],
    globals: HashMap<&'a [u8], (usize, usize)>,
}

impl<'a> References<'a> {
    pub fn new(inputs: &'a [Input]) -> Self {
        let mut globals: HashMap<&[u8], (usize, usize)> = HashMap::new();
        for (input, file) in inputs.iter().enumerate() {
            for (index, symbol) in file.symbols.iter().enumerate() {
                let definition = super::super::aliases::definition(inputs, (input, index));
                if !symbol.raw.n_type.is_ext() || definition.raw.n_type.typ() == macho::N_UNDF {
                    continue;
                }
                let old = globals.get(symbol.name.as_slice()).copied();
                if old.is_none_or(|(input, index)| {
                    super::super::aliases::definition(inputs, (input, index))
                        .raw
                        .n_desc
                        .contains(macho::N_WEAK_DEF)
                }) && (!definition.raw.n_desc.contains(macho::N_WEAK_DEF) || old.is_none())
                {
                    globals.insert(symbol.name.as_slice(), (input, index));
                }
            }
        }
        Self { inputs, globals }
    }

    fn symbol_record(
        &self,
        input: usize,
        index: usize,
    ) -> Result<Option<(usize, &super::super::Symbol)>, IrError> {
        let symbol = self.inputs[input]
            .symbols
            .get(index)
            .ok_or_else(|| error("invalid unwind relocation symbol"))?;
        // 已定义记录恢复原始输入地址；胜者替换由atom身份统一处理。
        // 特别是SUBTRACTOR的源函数不能提前替换，否则隐式PC修正会被改变。
        let (input, symbol) =
            if symbol.raw.n_type.typ() == macho::N_UNDF && symbol.raw.n_type.is_ext() {
                let Some(&(input, index)) = self.globals.get(symbol.name.as_slice()) else {
                    return Ok(None);
                };
                (input, &self.inputs[input].symbols[index])
            } else {
                (input, symbol)
            };
        if let Some(alias) = &symbol.alias {
            let Some((owner, index)) = alias.resolved else {
                return Ok(None);
            };
            return Ok(Some((owner, &self.inputs[owner].symbols[index])));
        }
        Ok(Some((input, symbol)))
    }

    fn symbol(&self, input: usize, index: usize) -> Result<Option<(usize, i128)>, IrError> {
        let Some((input, symbol)) = self.symbol_record(input, index)? else {
            return Ok(None);
        };
        Ok(
            matches!(symbol.raw.n_type.typ(), macho::N_SECT | macho::N_ABS)
                .then_some((input, i128::from(symbol.raw.n_value))),
        )
    }

    fn address(
        &self,
        input: usize,
        raw: &macho::RelocationInfo,
    ) -> Result<Option<(usize, i128)>, IrError> {
        if raw.r_extern {
            self.symbol(input, raw.r_symbolnum as usize)
        } else if raw.r_symbolnum == 0 {
            Ok(Some((input, 0)))
        } else {
            self.inputs[input]
                .sections
                .get(raw.r_symbolnum as usize - 1)
                .map(|s| Some((input, i128::from(s.header.addr))))
                .ok_or_else(|| error("invalid unwind relocation section"))
        }
    }

    fn containing(&self, input: usize, address: i128) -> Result<Location, IrError> {
        let address =
            u64::try_from(address).map_err(|_| error("negative unwind target address"))?;
        let mut matches = self.inputs[input]
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| address >= s.header.addr && address - s.header.addr < s.header.size);
        let (section, data) = matches
            .next()
            .ok_or_else(|| error("unwind target outside input sections"))?;
        if matches.next().is_some() {
            return Err(error("ambiguous unwind target section"));
        }
        Ok(Location {
            input,
            target: Target {
                section,
                offset: address - data.header.addr,
            },
        })
    }

    pub fn pointer(
        &self,
        input: usize,
        section: usize,
        offset: usize,
        encoding: Encoding,
        endian: Endianness,
        inverse: bool,
    ) -> Result<Option<(Location, usize)>, IrError> {
        let file = &self.inputs[input];
        let data = &file.sections[section];
        let mut reader = Reader {
            data: &data.data,
            offset,
            end: data.data.len(),
            endian,
            address_size: encoding.width,
        };
        let embedded = encoding.value(&mut reader)?;
        let mut records = Vec::new();
        let mut index = 0;
        while index < data.relocations.len() {
            let count =
                super::super::records::group_len(file.header.cputype, data.relocations[index]);
            if super::super::records::offset(data.relocations[index]) as usize == offset {
                records.extend(data.relocations[index..index + count].iter().copied());
            }
            index += count;
        }
        let pc = i128::from(data.header.addr) + offset as i128;
        let (owner, value) = match records.as_slice() {
            [] => (input, embedded),
            [Record::Plain(raw)] if raw.r_type.0 == 0 && !raw.r_pcrel => {
                if 1usize << raw.r_length != encoding.width {
                    return Err(error("unwind relocation width mismatch"));
                }
                if raw.r_extern {
                    let Some((input, address)) = self.address(input, raw)? else {
                        return Ok(None);
                    };
                    (input, embedded + address)
                } else {
                    (input, embedded)
                }
            }
            [Record::Scattered(raw)]
                if raw.r_type.0 == 0
                    && !raw.r_pcrel
                    && 1usize << raw.r_length == encoding.width =>
            {
                (input, embedded)
            }
            [Record::Plain(sub), Record::Plain(add)] => {
                let expected = match file.header.cputype {
                    macho::CPU_TYPE_X86_64 => macho::X86_64_RELOC_SUBTRACTOR,
                    macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32 => {
                        macho::ARM64_RELOC_SUBTRACTOR
                    }
                    _ => return Err(error("unsupported unwind subtractor CPU")),
                };
                if sub.r_type != expected
                    || add.r_type.0 != 0
                    || sub.r_pcrel
                    || add.r_pcrel
                    || sub.r_length != add.r_length
                    || 1usize << sub.r_length != encoding.width
                {
                    return Err(error("invalid unwind subtractor pair"));
                }
                let Some((add_input, add_address)) = self.address(input, add)? else {
                    return Ok(None);
                };
                let Some((sub_input, sub_address)) = self.address(input, sub)? else {
                    return Ok(None);
                };
                let signed = (embedded << (128 - encoding.width * 8)) >> (128 - encoding.width * 8);
                (
                    if inverse { sub_input } else { add_input },
                    add_address - sub_address + signed,
                )
            }
            [Record::Scattered(raw), Record::Scattered(pair)]
                if pair.r_type.0 == 1
                    && raw.r_length == pair.r_length
                    && !raw.r_pcrel
                    && !pair.r_pcrel =>
            {
                (
                    input,
                    (embedded << (128 - encoding.width * 8)) >> (128 - encoding.width * 8),
                )
            }
            _ => return Err(error("unsupported or duplicate unwind pointer relocation")),
        };
        let value = if encoding.pcrel {
            if inverse { pc - value } else { pc + value }
        } else {
            value
        };
        Ok(Some((self.containing(owner, value)?, records.len())))
    }

    /// 与字段重基址相同的原始段地址规则；PAIR 与 ADDEND 不被解释成新的目标。
    pub fn targets(
        &self,
        input: usize,
        section: usize,
        endian: Endianness,
    ) -> Result<Vec<(u32, Location)>, IrError> {
        let file = &self.inputs[input];
        let data = &file.sections[section];
        let mut result = Vec::new();
        let mut index = 0;
        while index < data.relocations.len() {
            let first = data.relocations[index];
            let count = super::super::records::group_len(file.header.cputype, first);
            let offset = super::super::records::offset(first);
            for raw in &data.relocations[index..index + count] {
                let target = match raw {
                    Record::Plain(raw)
                        if count == 2
                            && matches!(
                                file.header.cputype,
                                macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32
                            )
                            && raw.r_type == macho::ARM64_RELOC_ADDEND =>
                    {
                        None
                    }
                    Record::Plain(raw) if raw.r_extern => {
                        let symbol = &file.symbols[raw.r_symbolnum as usize];
                        if symbol.raw.n_type.typ() == macho::N_ABS {
                            None
                        } else if let Some((owner, address)) =
                            self.symbol(input, raw.r_symbolnum as usize)?
                        {
                            let addend = if count == 1 && raw.r_type.0 == 0 && !raw.r_pcrel {
                                super::super::relocation::embedded(
                                    &data.data,
                                    endian,
                                    offset,
                                    1usize << raw.r_length,
                                    true,
                                )?
                            } else {
                                0
                            };
                            Some(self.containing(owner, address + addend)?)
                        } else {
                            None
                        }
                    }
                    Record::Plain(raw) if raw.r_symbolnum != 0 => {
                        let address = if count == 1 {
                            super::super::relocation::local_referent(
                                data,
                                raw,
                                file.header.cputype,
                                endian,
                            )?
                        } else {
                            self.address(input, raw)?.map(|(_, address)| address)
                        };
                        address
                            .map(|address| self.containing(input, address))
                            .transpose()?
                    }
                    Record::Scattered(raw) => {
                        Some(self.containing(input, i128::from(raw.r_value))?)
                    }
                    _ => None,
                };
                if let Some(target) = target {
                    result.push((offset, target));
                }
            }
            index += count;
        }
        if let Some(slots) = &data.indirect {
            for (slot, entry) in slots.entries.iter().enumerate() {
                let Some(index) = entry.index() else {
                    continue;
                };
                if let Some((owner, symbol)) = self.symbol_record(input, index as usize)?
                    && symbol.raw.n_type.typ() == macho::N_SECT
                {
                    // 间接目录本身也是引用：stub和无重定位指针仍可保活局部异常表。
                    // 只加入身份依赖，不把stub字节误当成待写入的指针字段。
                    result.push((
                        u32::try_from(slot as u64 * u64::from(slots.width)).map_err(error)?,
                        Location {
                            input: owner,
                            target: Target {
                                section: usize::from(symbol.raw.n_sect - 1),
                                offset: symbol.raw.n_value
                                    - self.inputs[owner].sections
                                        [usize::from(symbol.raw.n_sect - 1)]
                                    .header
                                    .addr,
                            },
                        },
                    ));
                }
            }
        }
        Ok(result)
    }
}
