//! Itanium LSDA 的地址载体与索引分开解析；依据 LLVM21 libc++abi cxa_personality。
//! call-site 是函数／landing-pad 基准的偏移，action/spec/type 编号都不能作为指针改写。
use super::super::{Encoding, Input, Reader, error, reloc};
use forge_ir::IrError;
use std::collections::{BTreeMap, BTreeSet};

fn scalar(reader: &mut Reader<'_>, encoding: u8) -> Result<u64, IrError> {
    if encoding & 0xf0 != 0 {
        return Err(error("unsupported LSDA call-site base encoding"));
    }
    match encoding {
        1 => reader.leb(),
        9 => {
            u64::try_from(reader.signed_leb()?).map_err(|_| error("negative LSDA call-site offset"))
        }
        _ => u64::try_from(Encoding::new(encoding, reader.address_size)?.value(reader)?)
            .map_err(|_| error("negative LSDA call-site offset")),
    }
}

fn pointer(
    file: &mut Input,
    original: &Input,
    section: usize,
    field: (u64, usize),
    encoding: Encoding,
    reader: &mut Reader<'_>,
    nullable: bool,
) -> Result<(), IrError> {
    let (start, offset) = field;
    let value = encoding.value(reader)?;
    if reloc::has_pointer(original, section, offset) {
        let field = original.sections[section]
            .relocations
            .iter()
            .copied()
            .find(|&record| super::super::super::records::offset(record) as usize == offset)
            .unwrap();
        if super::super::super::records::width(field) != encoding.width {
            return Err(error("LSDA pointer relocation width mismatch"));
        }
        reloc::reanchor(
            file,
            original,
            section,
            start,
            offset,
            encoding,
            reader.endian,
        )?;
    } else if value != 0 || !nullable {
        let target = reloc::target(original, section, offset, encoding, reader.endian)?.0;
        reloc::pointer(
            file,
            section,
            (start, offset),
            target,
            encoding,
            false,
            reader.endian,
        )?;
    }
    Ok(())
}

pub(super) fn prepare(
    file: &mut Input,
    original: &Input,
    section: usize,
    start: u64,
    end: u64,
    config: &crate::TargetConfig,
) -> Result<u64, IrError> {
    let mut reader = Reader {
        data: &original.sections[section].data,
        offset: usize::try_from(start).map_err(error)?,
        end: usize::try_from(end).map_err(error)?,
        endian: config.endianness(),
        address_size: usize::from(config.architecture().address_size().unwrap().bytes()),
    };
    let lp = reader.byte()?;
    if lp != 0xff {
        let encoding = Encoding::new(lp, reader.address_size)?;
        let offset = reader.offset;
        pointer(
            file,
            original,
            section,
            (start, offset),
            encoding,
            &mut reader,
            false,
        )?;
    }
    let types = reader.byte()?;
    let type_encoding = (types != 0xff)
        .then(|| Encoding::new(types, reader.address_size))
        .transpose()?;
    let type_base = if type_encoding.is_some() {
        Some(reader.augmentation_end()?)
    } else {
        None
    };
    let call_encoding = reader.byte()?;
    let call_end = reader.augmentation_end()?;
    if type_base.is_some_and(|base| base < call_end) {
        return Err(error("LSDA type table overlaps call-site table"));
    }
    let old_end = reader.end;
    reader.end = call_end;
    let mut actions = BTreeSet::new();
    while reader.offset < call_end {
        let start = scalar(&mut reader, call_encoding)?;
        let length = scalar(&mut reader, call_encoding)?;
        start
            .checked_add(length)
            .ok_or_else(|| error("LSDA call-site range overflow"))?;
        scalar(&mut reader, call_encoding)?;
        let action = reader.leb()?;
        if action != 0 {
            let offset = call_end
                .checked_add(usize::try_from(action - 1).map_err(error)?)
                .ok_or_else(|| error("LSDA action offset overflow"))?;
            actions.insert(offset);
        }
    }
    reader.end = type_base.unwrap_or(old_end);
    let mut used_end = call_end;
    let mut decoded = BTreeMap::<usize, usize>::new();
    let mut indices = BTreeSet::new();
    let mut specs = BTreeSet::new();
    for mut action in actions {
        let mut path = BTreeSet::new();
        loop {
            if !path.insert(action) {
                return Err(error("cyclic LSDA action chain"));
            }
            if decoded.contains_key(&action) {
                break;
            }
            if action < call_end || action >= reader.end {
                return Err(error("LSDA action outside action table"));
            }
            reader.offset = action;
            let index = reader.signed_leb()?;
            let relative_to = reader.offset;
            let next = reader.signed_leb()?;
            if decoded
                .range(..reader.offset)
                .next_back()
                .is_some_and(|(_, &end)| end > action)
            {
                return Err(error("overlapping LSDA action records"));
            }
            decoded.insert(action, reader.offset);
            used_end = used_end.max(reader.offset);
            if index > 0 {
                indices.insert(index as u64);
            } else if index < 0 {
                specs.insert(index);
            }
            if next == 0 {
                break;
            }
            action = usize::try_from(relative_to as i128 + i128::from(next))
                .map_err(|_| error("LSDA action offset overflow"))?;
        }
    }
    let action_end = used_end;
    reader.end = old_end;
    for index in specs {
        let base =
            type_base.ok_or_else(|| error("LSDA exception specification has no type table"))?;
        reader.offset = usize::try_from(base as i128 - i128::from(index) - 1).map_err(error)?;
        loop {
            let index = reader.leb()?;
            if index == 0 {
                break;
            }
            indices.insert(index);
        }
        used_end = used_end.max(reader.offset);
    }
    if let Some(&maximum) = indices.last() {
        let base = type_base.ok_or_else(|| error("LSDA catch action has no type table"))?;
        let encoding = type_encoding.unwrap();
        let bytes = usize::try_from(maximum)
            .map_err(error)?
            .checked_mul(encoding.width)
            .ok_or_else(|| error("LSDA type index overflow"))?;
        let begin = base
            .checked_sub(bytes)
            .filter(|&begin| begin >= action_end)
            .ok_or_else(|| error("LSDA type table overlaps action records"))?;
        for offset in (begin..base).step_by(encoding.width) {
            reader.offset = offset;
            pointer(
                file,
                original,
                section,
                (start, offset),
                encoding,
                &mut reader,
                true,
            )?;
        }
        used_end = used_end.max(base);
    } else if let Some(base) = type_base {
        used_end = used_end.max(base);
    }
    Ok(used_end as u64)
}
