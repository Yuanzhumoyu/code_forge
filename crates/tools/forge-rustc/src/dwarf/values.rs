//! 源码值在对象发射前保留目标字节和符号地址。
//! 片段组合独立于机器指令集和宿主宽度。
use super::target::DwarfAddressSpaces;
use super::types::ExpressionEncoding;
use code_forge::forge_object::DebugRelocation;
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub(super) struct Expression {
    pub bytes: Vec<u8>,
    pub relocations: Vec<DebugRelocation>,
}

impl Expression {
    pub fn bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            relocations: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut spans = Vec::new();
        for relocation in &self.relocations {
            if relocation.width == 0 {
                return Err("debug value has a zero-width relocation".into());
            }
            let end = relocation
                .offset
                .checked_add(usize::from(relocation.width))
                .ok_or("debug value relocation extent overflows")?;
            let bytes = self
                .bytes
                .get(relocation.offset..end)
                .ok_or("debug value relocation is outside its expression")?;
            if bytes.iter().any(|byte| *byte != 0) {
                return Err("debug value relocation bytes must be zero".into());
            }
            spans.push((relocation.offset, end));
        }
        spans.sort_unstable();
        if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err("debug value relocations overlap".into());
        }
        Ok(())
    }

    fn append(&mut self, mut other: Self) -> Result<(), String> {
        other.validate()?;
        for relocation in &mut other.relocations {
            relocation.offset = relocation
                .offset
                .checked_add(self.bytes.len())
                .ok_or("composite value relocation offset overflows")?;
        }
        self.bytes.append(&mut other.bytes);
        self.relocations.append(&mut other.relocations);
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct ConstantAddress {
    pub offset: usize,
    pub bytes: u8,
    pub address_space: u32,
    pub symbol: String,
    pub addend: i64,
}

#[derive(Clone, Debug)]
pub enum ConstantValue {
    /// 按目标端序保存对象字节，包括标量与标量对载体。
    Immediate {
        bytes: Vec<u8>,
        addresses: Vec<ConstantAddress>,
    },
    /// 复用程序的分配图，包括指针引用边和填充字节。
    Allocation {
        symbol: String,
        offset: i64,
        bytes: u64,
        address_space: u32,
    },
}

impl ConstantValue {
    pub fn validate(&self, expected_bytes: u64) -> Result<(), String> {
        match self {
            Self::Immediate { bytes, addresses } => {
                if bytes.len() as u64 != expected_bytes {
                    return Err("debug constant differs from its source type extent".into());
                }
                let expression = Expression {
                    bytes: bytes.clone(),
                    relocations: addresses
                        .iter()
                        .map(|address| {
                            DebugRelocation::address(
                                address.offset,
                                address.bytes,
                                &address.symbol,
                                address.addend,
                            )
                        })
                        .collect(),
                };
                expression.validate()?;
                for address in addresses {
                    validate_symbol(&address.symbol)?;
                }
            }
            Self::Allocation { symbol, bytes, .. } => {
                validate_symbol(symbol)?;
                if *bytes != expected_bytes {
                    return Err("debug allocation view differs from its source type extent".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn resolve_symbols(&mut self, symbols: &HashMap<String, String>) {
        match self {
            Self::Immediate { addresses, .. } => {
                for address in addresses {
                    if let Some(symbol) = symbols.get(&address.symbol) {
                        address.symbol = symbol.clone();
                    }
                }
            }
            Self::Allocation { symbol, .. } => {
                if let Some(resolved) = symbols.get(symbol) {
                    *symbol = resolved.clone();
                }
            }
        }
    }

    pub(super) fn encode(
        &self,
        encoding: ExpressionEncoding,
        spaces: &DwarfAddressSpaces,
    ) -> Result<Expression, String> {
        let total_bits = match self {
            Self::Immediate { bytes, .. } => bytes.len() as u64,
            Self::Allocation { bytes, .. } => *bytes,
        }
        .checked_mul(8)
        .ok_or("debug constant bit extent overflows")?;
        let mut pieces = self.pieces(encoding, spaces)?;
        if pieces.len() == 1 && pieces[0].offset_bits == 0 && pieces[0].size_bits == total_bits {
            return Ok(pieces.pop().unwrap().expression.unwrap());
        }
        composite(total_bits, pieces)
    }

    /// 符号指针使用 DW_OP_addr；嵌入隐式字节的指针在进程映像移动时
    /// 无法由调试器重定位。公开组成部分，让外层 MIR 碎片直接组合，
    /// 避免嵌套组合描述或重复应用片段偏移。
    pub(super) fn pieces(
        &self,
        encoding: ExpressionEncoding,
        spaces: &DwarfAddressSpaces,
    ) -> Result<Vec<Piece>, String> {
        match self {
            Self::Immediate { bytes, addresses } => {
                self.validate(bytes.len() as u64)?;
                let mut addresses: Vec<_> = addresses.iter().collect();
                addresses.sort_by_key(|address| address.offset);
                let mut pieces = Vec::new();
                let mut cursor = 0;
                for address in addresses {
                    published_symbol(&address.symbol)?;
                    if address.bytes > encoding.address_bytes {
                        return Err(
                            "debug constant pointer exceeds the target address value carrier"
                                .into(),
                        );
                    }
                    if address.address_space != spaces.default
                        && !spaces.classes.contains_key(&address.address_space)
                    {
                        return Err(
                            "debug constant pointer lacks a target DWARF address class".into()
                        );
                    }
                    if cursor < address.offset {
                        pieces.push(immediate_piece(cursor, &bytes[cursor..address.offset])?);
                    }
                    let mut expression = Expression::bytes(vec![0x03]);
                    expression.relocations.push(DebugRelocation::address(
                        1,
                        encoding.address_bytes,
                        &address.symbol,
                        address.addend,
                    ));
                    expression
                        .bytes
                        .resize(1 + usize::from(encoding.address_bytes), 0);
                    expression.bytes.push(0x9f); // DW_OP_stack_value
                    pieces.push(Piece {
                        offset_bits: (address.offset as u64)
                            .checked_mul(8)
                            .ok_or("debug address bit offset overflows")?,
                        size_bits: u64::from(address.bytes) * 8,
                        source_bit_offset: 0,
                        expression: Some(expression),
                    });
                    cursor = address.offset + usize::from(address.bytes);
                }
                if cursor < bytes.len() || pieces.is_empty() {
                    pieces.push(immediate_piece(cursor, &bytes[cursor..])?);
                }
                Ok(pieces)
            }
            Self::Allocation {
                symbol,
                offset,
                address_space,
                ..
            } => {
                published_symbol(symbol)?;
                if *address_space != spaces.default {
                    return Err(
                        "debug allocation location requires a target address-space contract".into(),
                    );
                }
                let mut expression = Expression::bytes(vec![0x03]); // DW_OP_addr
                expression.relocations.push(DebugRelocation::address(
                    1,
                    encoding.address_bytes,
                    symbol,
                    *offset,
                ));
                expression
                    .bytes
                    .resize(1 + usize::from(encoding.address_bytes), 0);
                Ok(vec![Piece {
                    offset_bits: 0,
                    size_bits: self
                        .byte_extent()
                        .checked_mul(8)
                        .ok_or("debug allocation bit extent overflows")?,
                    source_bit_offset: 0,
                    expression: Some(expression),
                }])
            }
        }
    }

    fn byte_extent(&self) -> u64 {
        match self {
            Self::Immediate { bytes, .. } => bytes.len() as u64,
            Self::Allocation { bytes, .. } => *bytes,
        }
    }
}

fn immediate_piece(offset: usize, bytes: &[u8]) -> Result<Piece, String> {
    let mut expression = Expression::bytes(vec![0x9e]); // DW_OP_implicit_value
    uleb(&mut expression.bytes, bytes.len() as u64);
    expression.bytes.extend(bytes);
    Ok(Piece {
        offset_bits: (offset as u64)
            .checked_mul(8)
            .ok_or("debug constant bit offset overflows")?,
        size_bits: (bytes.len() as u64)
            .checked_mul(8)
            .ok_or("debug constant bit extent overflows")?,
        source_bit_offset: 0,
        expression: Some(expression),
    })
}

fn validate_symbol(symbol: &str) -> Result<(), String> {
    if symbol.is_empty() || symbol.as_bytes().contains(&0) {
        return Err("debug constant has an invalid address symbol".into());
    }
    Ok(())
}

fn published_symbol(symbol: &str) -> Result<(), String> {
    validate_symbol(symbol)?;
    if symbol.starts_with("$forge_data_root_") {
        return Err("debug constant still refers to a task-local data root".into());
    }
    Ok(())
}

pub(super) struct Piece {
    pub offset_bits: u64,
    pub size_bits: u64,
    pub source_bit_offset: u64,
    pub expression: Option<Expression>,
}

/// 缺失区间没有表达式，DWARF 将其解释为不可用。
/// 非整字节片段使用 bit_piece，并保留它在来源值中的位偏移。
pub(super) fn composite(total_bits: u64, mut pieces: Vec<Piece>) -> Result<Expression, String> {
    pieces.sort_by_key(|piece| piece.offset_bits);
    let mut expression = Expression::default();
    let mut cursor = 0;
    for piece in pieces {
        let end = piece
            .offset_bits
            .checked_add(piece.size_bits)
            .ok_or("debug fragment extent overflows")?;
        if end > total_bits {
            return Err("debug fragment exceeds its source variable".into());
        }
        if piece.size_bits == 0 {
            continue;
        }
        if piece.offset_bits < cursor {
            return Err("debug source fragments overlap".into());
        }
        if piece.offset_bits > cursor {
            piece_operator(&mut expression.bytes, piece.offset_bits - cursor, 0);
        }
        if let Some(value) = piece.expression {
            expression.append(value)?;
        }
        piece_operator(
            &mut expression.bytes,
            piece.size_bits,
            piece.source_bit_offset,
        );
        cursor = end;
    }
    if cursor < total_bits {
        piece_operator(&mut expression.bytes, total_bits - cursor, 0);
    }
    expression.validate()?;
    Ok(expression)
}

fn piece_operator(bytes: &mut Vec<u8>, bits: u64, source_offset: u64) {
    if bits.is_multiple_of(8) && source_offset == 0 {
        bytes.push(0x93);
        uleb(bytes, bits / 8); // DW_OP_piece
    } else {
        bytes.push(0x9d);
        uleb(bytes, bits);
        uleb(bytes, source_offset); // DW_OP_bit_piece
    }
}

fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 127) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 128 });
        if value == 0 {
            return;
        }
    }
}

#[cfg(test)]
#[path = "values/tests.rs"]
mod tests;
