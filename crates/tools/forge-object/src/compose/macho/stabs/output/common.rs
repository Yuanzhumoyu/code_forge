//! common 目录以数据所有者整组选择；先校验输家，再过滤，并保持成员的相对值。
use super::*;

pub(super) fn plan(
    input: usize,
    block: &Common,
    mut data: owners::Data,
    inputs: &[Input],
    names: &HashMap<&[u8], usize>,
    bindings: &owners::Bindings,
) -> Result<owners::Data, IrError> {
    let owner = block
        .owner
        .ok_or_else(|| error("Mach-O STAB common has no owner"))?;
    if let Some(local) = block.local_address
        && (data.input != input
            || data
                .address
                .is_none_or(|root| root.section != local.section || root.offset != local.offset))
    {
        return Err(error("Mach-O STAB local common address differs from owner"));
    }
    if let Some(section) = block.end_section
        && (data.input != input || data.address.is_none_or(|root| root.section != section))
    {
        return Err(error("Mach-O STAB common section differs from owner"));
    }
    if data.live
        && let Owner::Symbol(index) = owner
    {
        owners::unambiguous(&inputs[input].symbols[index].name, names)?;
    }
    if data.address.is_none()
        && let Owner::Symbol(index) = owner
        && let Some(&binding) = bindings.get(&(input, index))
    {
        // 暂定定义没有原数据 atom，调试名字会绑定到最终 common 或强定义。
        // 同时检查原声明和最终存储的范围，避免首次合成成功、再次读取才发现越界。
        let size = match (data.size, binding.size) {
            (Some(original), Some(selected)) => Some(original.min(selected)),
            (original, selected) => original.or(selected),
        };
        data = owners::Data { size, ..binding };
    }
    Ok(data)
}

pub(super) fn member(
    block: &owners::Data,
    offset: u64,
    layout: &Layout,
    atoms: &atoms::Plan,
) -> Result<u64, IrError> {
    if block.size.is_some_and(|size| offset > size) {
        return Err(error("Mach-O STAB common member exceeds block"));
    }
    let Some(address) = block.address else {
        return Ok(offset);
    };
    let address = Address {
        section: address.section,
        offset: address
            .offset
            .checked_add(offset)
            .ok_or_else(|| error("Mach-O STAB common member offset overflow"))?,
    };
    // 已淘汰数据的原范围同样检查，但不能把其调试成员移植到替代定义。
    if !block.live {
        return Ok(offset);
    }
    let end = block.size == Some(offset) && offset != 0;
    let mapped = position(block.input, address, end, layout, atoms)?
        .ok_or_else(|| error("Mach-O STAB common member was discarded"))?;
    let start = block.position.unwrap();
    if mapped.section != start.section {
        return Err(error("Mach-O STAB common member changed section"));
    }
    mapped
        .value
        .checked_sub(start.value)
        .ok_or_else(|| error("Mach-O STAB common member precedes block"))
}

pub(super) fn length(block: &owners::Data, offset: u64, length: u64) -> Result<(), IrError> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| error("Mach-O STAB common member length overflow"))?;
    if block.size.is_some_and(|size| end > size) {
        return Err(error("Mach-O STAB common member length exceeds block"));
    }
    Ok(())
}
