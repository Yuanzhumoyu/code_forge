//! 数据字段在变更正式对象前完整准备。标准对象编码器负责格式/架构能力，
//! 本层只表达绝对地址、当前位置相对地址和编码器支持的符号差。
use forge_ir::util::big::Big;
use forge_ir::{DataExpression, DataRelocation, IrError};
use object::write::{Relocation, Symbol, SymbolSection};
use object::{
    RelocationEncoding, RelocationFlags, RelocationKind, SectionKind, SymbolFlags, SymbolKind,
    SymbolScope,
};

pub(crate) struct Prepared {
    pub bytes: Vec<u8>,
    pub relocations: Vec<Record>,
}

pub(crate) struct Record {
    pub offset: u64,
    pub symbol: String,
    pub subtractor: Option<String>,
    pub addend: i64,
    pub flags: RelocationFlags,
}

pub(crate) fn prepare(
    target: &crate::TargetConfig,
    name: &str,
    bytes: &[u8],
    relocations: &[DataRelocation],
) -> Result<Prepared, IrError> {
    DataRelocation::validate_all(relocations, bytes.len() as u64)?;
    let mut prepared = Prepared {
        bytes: bytes.to_vec(),
        relocations: vec![],
    };
    if relocations.is_empty() {
        return Ok(prepared);
    }
    let mut constants = Vec::new();
    for relocation in relocations {
        let bits = relocation.value.bits;
        let affine = crate::data_expression::lower(&relocation.value)?;
        if affine.symbols.is_empty() {
            constants.push(DataRelocation {
                offset: relocation.offset,
                value: DataExpression::integer(bits, affine.constant),
            });
            continue;
        }
        let mut positive = None;
        let mut negative = None;
        for (symbol, coefficient) in affine.symbols {
            if symbol.addr_space != 0 {
                return Err(IrError::Unsupported(
                    "object data needs an address-space relocation model".into(),
                ));
            }
            let coefficient = coefficient.truncate_to_bits_signed(bits).try_to_i64();
            match coefficient {
                Some(1) if positive.is_none() => positive = Some(symbol.name.to_string()),
                Some(-1) if negative.is_none() => negative = Some(symbol.name.to_string()),
                _ => return Err(unsupported()),
            }
        }
        let symbol = positive.ok_or_else(unsupported)?;
        // Generic 对象重定位的 size 字段是 u8；真正支持的宽度交由编码器检查。
        // 不整字节的符号字段需要掩码语义，不能扩大成会写坏高位的整数重定位。
        let size = u8::try_from(bits)
            .ok()
            .filter(|_| bits.is_multiple_of(8))
            .ok_or_else(unsupported)?;
        let mut constant = affine.constant.truncate_to_bits_signed(bits);
        let (kind, subtractor) = if negative.as_deref() == Some(name) {
            // S - Base + A = S - P + (A + 字段偏移)，P 是重定位字段地址。
            constant = constant + Big::from(relocation.offset);
            (RelocationKind::Relative, None)
        } else {
            (RelocationKind::Absolute, negative)
        };
        let addend = constant.try_to_i64().ok_or_else(unsupported)?;
        let start = usize::try_from(relocation.offset).map_err(|_| unsupported())?;
        prepared.bytes[start..start + usize::from(size / 8)].fill(0);
        prepared.relocations.push(Record {
            offset: relocation.offset,
            symbol,
            subtractor,
            addend,
            flags: RelocationFlags::Generic {
                kind,
                encoding: RelocationEncoding::Generic,
                size,
            },
        });
    }
    let endian = match target.endianness() {
        object::Endianness::Little => forge_ir::Endianness::Little,
        object::Endianness::Big => forge_ir::Endianness::Big,
    };
    DataRelocation::apply_all(
        &constants,
        &mut prepared.bytes,
        endian,
        |_, _| unreachable!(),
    )?;
    // 编码器可能拒绝某种符号差/字段宽度，或只支持零 addend；在真实对象
    // 登记符号前做同样的翻译和序列化，避免失败留下半个数据定义。
    let mut probe = target.object();
    let section = probe.add_section(Vec::new(), b".data".to_vec(), SectionKind::Data);
    probe.append_section_data(section, &prepared.bytes, 1);
    let mut symbols = std::collections::HashMap::new();
    for record in &prepared.relocations {
        let mut intern = |name: &str| {
            *symbols.entry(name.to_owned()).or_insert_with(|| {
                let mut object_name = name.as_bytes().to_vec();
                if let Some(prefix) = probe.mangling().global_prefix() {
                    object_name.insert(0, prefix);
                }
                probe.add_symbol(Symbol {
                    name: object_name,
                    value: 0,
                    size: 0,
                    kind: SymbolKind::Unknown,
                    scope: SymbolScope::Unknown,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::None,
                })
            })
        };
        let symbol = intern(&record.symbol);
        let subtractor = record.subtractor.as_deref().map(intern);
        probe
            .add_relocation_with_subtractor(
                section,
                Relocation {
                    offset: record.offset,
                    symbol,
                    addend: record.addend,
                    flags: record.flags,
                },
                subtractor,
            )
            .map_err(|e| IrError::Unsupported(e.to_string()))?;
    }
    probe
        .write()
        .map_err(|e| IrError::Unsupported(e.to_string()))?;
    Ok(prepared)
}

fn unsupported() -> IrError {
    IrError::Unsupported("data expression requires an unsupported object relocation".into())
}
