//! 函数拥有异常表的使用权；共享、外部引用与保活属性通过可达图保留附属内容。
//! 只选择由LSDA目录证明的既有atom，普通数据仍按组成对象的原有交付契约保留。
use super::{
    Directory, Input, Target, atoms,
    references::{Location, References},
};
use forge_ir::IrError;
use object::macho;
use std::collections::{BTreeMap, BTreeSet};

mod table;

pub(super) fn prepare(
    config: &crate::TargetConfig,
    inputs: &mut [Input],
    directory: &Directory,
    plan: &mut atoms::Plan,
) -> Result<(), IrError> {
    let mut tables = BTreeSet::new();
    let mut live_tables = BTreeSet::new();
    {
        let references = References::new(inputs);
        for (input, sections) in directory.sections.iter().enumerate() {
            for (section, frames) in sections.iter().enumerate() {
                for frame in frames.iter().flatten() {
                    let Some(pointer) = frame.lsda else { continue };
                    let Some((location, _)) = references.pointer(
                        input,
                        section,
                        pointer.offset,
                        pointer.encoding,
                        config.endianness(),
                        false,
                    )?
                    else {
                        continue;
                    };
                    tables.insert(location);
                    if plan.original_live(input, section, frame.start)? {
                        live_tables.insert(location);
                    }
                }
            }
        }
    }
    if tables.is_empty() {
        return Ok(());
    }
    let mut candidates = BTreeSet::new();
    let mut roots = BTreeSet::new();
    let mut ranges = BTreeMap::<atoms::Id, Vec<(u64, u64)>>::new();
    // 每份输入只取一次快照，不能为每张异常表重复复制整份对象。
    let originals = inputs.to_vec();
    for &location in &tables {
        let Location {
            input,
            target: Target { section, offset },
        } = location;
        let id = plan.locate(input, section, offset)?;
        let (_, atom_end) = plan.bounds(id);
        let next = tables
            .range((
                std::ops::Bound::Excluded(location),
                std::ops::Bound::Unbounded,
            ))
            .next()
            .filter(|next| next.input == input && next.target.section == section)
            .map_or(atom_end, |next| atom_end.min(next.target.offset));
        // 所有输入的附属目录先校验，即使其函数已被替换也不能跳过坏表。
        let end = table::prepare(
            &mut inputs[input],
            &originals[input],
            section,
            offset,
            next,
            config,
        )
        .map_err(|cause| {
            super::error(format!(
                "LSDA input {input}, section {section}, offset {offset}: {cause}"
            ))
        })?;
        ranges.entry(id).or_default().push((offset, end));
        let canonical = plan.canonical(id)?;
        if plan.live(canonical)? {
            candidates.insert(canonical);
            if live_tables.contains(&location) {
                roots.insert(canonical);
            }
        }
    }
    // 共享选择单元中的非表内容没有被函数私有拥有。只有目录覆盖或零填充时才能删除。
    for (&id, spans) in &ranges {
        let (start, end) = plan.bounds(id);
        let data = &inputs[id.input].sections[id.section].data;
        let mut cursor = start;
        let mut other_content = false;
        for &(start, end) in spans {
            other_content |= data[cursor as usize..start as usize]
                .iter()
                .any(|&byte| byte != 0);
            cursor = end;
        }
        other_content |= data[cursor as usize..end as usize]
            .iter()
            .any(|&byte| byte != 0);
        if other_content {
            roots.insert(plan.canonical(id)?);
        }
    }
    let references = References::new(inputs);
    let mut edges = BTreeMap::<atoms::Id, BTreeSet<atoms::Id>>::new();
    let mut reverse = BTreeMap::<atoms::Id, BTreeSet<atoms::Id>>::new();
    for (input, file) in inputs.iter().enumerate() {
        for (section, data) in file.sections.iter().enumerate() {
            for (offset, target) in references.targets(input, section, config.endianness())? {
                let source = plan.locate(input, section, u64::from(offset))?;
                if !plan.live(source)? {
                    continue;
                }
                let target = plan.canonical(plan.locate(
                    target.input,
                    target.target.section,
                    target.target.offset,
                )?)?;
                if !plan.live(target)? {
                    continue;
                }
                edges.entry(source).or_default().insert(target);
                if !candidates.contains(&source) {
                    roots.insert(source);
                }
                if data.header.flags.contains(macho::S_ATTR_LIVE_SUPPORT) {
                    // LLD 的 live_support 是反向依赖，必须与正常边一起求固定点。
                    reverse.entry(target).or_default().insert(source);
                }
            }
        }
        for symbol in file
            .symbols
            .iter()
            .filter(|s| s.raw.n_type.typ() == macho::N_SECT)
        {
            let section = usize::from(symbol.raw.n_sect - 1);
            let offset = symbol.raw.n_value - file.sections[section].header.addr;
            let id = plan.canonical(plan.locate(input, section, offset)?)?;
            if plan.live(id)?
                && (symbol.raw.n_type.is_ext()
                    || symbol.raw.n_desc.contains(macho::N_NO_DEAD_STRIP)
                    || symbol.raw.n_desc.contains(macho::REFERENCED_DYNAMICALLY)
                    || file.sections[section]
                        .header
                        .flags
                        .contains(macho::S_ATTR_NO_DEAD_STRIP))
            {
                roots.insert(id);
            }
        }
        // 段级保活即使没有命名符号也有效。
        for &id in candidates.iter().filter(|id| id.input == input) {
            if file.sections[id.section]
                .header
                .flags
                .contains(macho::S_ATTR_NO_DEAD_STRIP)
            {
                roots.insert(id);
            }
        }
    }
    let mut live = BTreeSet::new();
    let mut work = roots.into_iter().collect::<Vec<_>>();
    while let Some(id) = work.pop() {
        if !live.insert(id) {
            continue;
        }
        work.extend(edges.get(&id).into_iter().flatten().copied());
        work.extend(reverse.get(&id).into_iter().flatten().copied());
    }
    for id in candidates.difference(&live).copied().collect::<Vec<_>>() {
        plan.discard(id.input, id.section, plan.bounds(id).0)?;
    }
    Ok(())
}
