//! 锚点来自目标声明和完整函数记录；位置、目标身份、数学 addend 都须一致。
use forge_codegen::{AddressBase, CompiledFunction, RelocKind, Relocation, RelocationTarget};
use forge_ir::IrError;

pub(super) fn source(
    func: &CompiledFunction,
    record: &Relocation,
    name: &str,
    offset: i64,
) -> Result<usize, IrError> {
    let error = |reason: &str| {
        IrError::Emit(format!(
            "object relocation '{}' at {} cannot anchor to '{name}' at distance {offset}: {reason}",
            record.reloc, record.offset,
        ))
    };
    let position =
        i128::try_from(record.offset).map_err(|_| error("position overflow"))? + i128::from(offset);
    let position =
        usize::try_from(position).map_err(|_| error("source position is outside the function"))?;
    let mut sources = func
        .relocations
        .iter()
        .filter(|source| source.offset == position && source.reloc.as_ref() == name);
    let source = sources
        .next()
        .ok_or_else(|| error("missing source record"))?;
    if sources.next().is_some() {
        return Err(error("ambiguous source records"));
    }
    if source.symbol != record.symbol {
        return Err(error("target identities differ"));
    }
    if source.endian != record.endian {
        return Err(error("field endianness differs"));
    }
    let base = |kind: RelocKind| match kind {
        RelocKind::Address {
            target: RelocationTarget::Direct,
            base:
                AddressBase::Relative {
                    adjustment,
                    page_bits: 0,
                },
            ..
        } => Some(adjustment),
        _ => None,
    };
    let original =
        base(record.kind).ok_or_else(|| error("requires a direct unpaged PC-relative child"))?;
    let parent =
        base(source.kind).ok_or_else(|| error("requires a direct unpaged PC-relative source"))?;
    // 两条字段变换前必须指向同一个 S+A-P；不能把附近但不同目标的 HI 记录借作锚点。
    if i128::from(record.addend) + i128::from(original) + i128::from(offset)
        != i128::from(source.addend) + i128::from(parent)
    {
        return Err(error("address expressions differ"));
    }
    Ok(position)
}
