//! STABS 的单冒号分隔符与 C++ 的双冒号不是同一语法；名字按字节处理，不依赖宿主编码。
use super::*;

pub(super) fn descriptor(name: &[u8]) -> Option<(&[u8], &[u8])> {
    let index = name.iter().enumerate().find_map(|(index, &byte)| {
        (byte == b':'
            && (index == 0 || name[index - 1] != b':')
            && name.get(index + 1) != Some(&b':'))
        .then_some(index)
    })?;
    Some((&name[..index], &name[index + 1..]))
}

pub(super) fn is_type(symbol: &Symbol) -> bool {
    kind(symbol) == macho::N_LSYM
        && descriptor(&symbol.name)
            .is_some_and(|(_, value)| matches!(value.first(), Some(b't' | b'T')))
}

pub(super) fn global_name(name: &[u8]) -> Vec<u8> {
    if let Some((name, value)) = descriptor(name)
        && value.starts_with(b"G")
    {
        // Apple ld64 对 GSYM 的源语言名字添加 Mach-O 的 C 符号前缀。
        let mut result = vec![b'_'];
        result.extend_from_slice(name);
        result
    } else {
        name.to_vec()
    }
}

pub(super) fn symbol(symbols: &[Symbol], name: &[u8]) -> Result<Option<usize>, IrError> {
    let mut ordinary = None;
    let mut alias = None;
    for (index, symbol) in symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| symbol.name == name)
    {
        let slot = if symbol.raw.n_type.typ() == macho::N_INDR {
            &mut alias
        } else {
            &mut ordinary
        };
        if slot.replace(index).is_some() {
            return Err(error("ambiguous Mach-O STAB global link symbol"));
        }
    }
    if let (Some(alias), Some(ordinary)) = (alias, ordinary) {
        let raw = &symbols[ordinary].raw;
        // 未解析的公开别名携带 N_INDR 关系记录和 N_UNDF 重定位绑定记录；两者是一个名字身份。
        // 同名实定义或多个局部定义仍然有歧义，不能替调试器随意挑选一个地址。
        if !symbols[alias].raw.n_type.is_ext()
            || !raw.n_type.is_ext()
            || raw.n_type.typ() != macho::N_UNDF
            || raw.n_value != 0
        {
            return Err(error("ambiguous Mach-O STAB global link symbol"));
        }
    }
    Ok(alias.or(ordinary))
}
