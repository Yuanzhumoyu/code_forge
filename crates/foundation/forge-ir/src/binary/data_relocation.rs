//! 数据表达式的结构编码；深度与长度在分配前检查，未知操作不降级成零。
use super::{
    consts,
    reader::Cursor,
    writer::{self, Writer},
};
use crate::{
    DataBinaryOp as Op, DataExpression as Expr, DataExpressionKind as Kind, DataRelocation, ImmStr,
    IrError,
};

pub(super) fn encode(out: &mut Vec<u8>, w: &mut Writer, values: &[DataRelocation]) {
    writer::put_varint(out, values.len() as u64);
    for value in values {
        writer::put_varint(out, value.offset);
        encode_expr(out, w, &value.value);
    }
}

fn encode_expr(out: &mut Vec<u8>, w: &mut Writer, value: &Expr) {
    writer::put_varint(out, u64::from(value.bits));
    match &value.kind {
        Kind::Integer(value) => {
            writer::put_u8(out, 0);
            consts::encode_big(out, value);
        }
        Kind::Symbol { name, addr_space } => {
            writer::put_u8(out, 1);
            writer::put_varint(out, u64::from(w.intern(name)));
            writer::put_varint(out, u64::from(*addr_space));
        }
        Kind::Resize { value, signed } => {
            writer::put_u8(out, 2);
            writer::put_u8(out, u8::from(*signed));
            encode_expr(out, w, value);
        }
        Kind::Binary { op, lhs, rhs } => {
            writer::put_u8(out, 3);
            writer::put_u8(out, *op as u8);
            encode_expr(out, w, lhs);
            encode_expr(out, w, rhs);
        }
        Kind::Unsupported(reason) => {
            writer::put_u8(out, 4);
            writer::put_varint(out, u64::from(w.intern(reason)));
        }
    }
}

pub(super) fn decode(
    c: &mut Cursor<'_>,
    strings: &[ImmStr],
) -> Result<Vec<DataRelocation>, IrError> {
    let count = c.read_usize()?;
    if count > c.remaining() {
        return Err(error(c, "data relocation count exceeds remaining bytes"));
    }
    let mut out = Vec::new();
    for _ in 0..count {
        let relocation = DataRelocation {
            offset: c.read_varint()?,
            value: decode_expr(c, strings, 0)?,
        };
        relocation
            .value
            .validate_structure()
            .map_err(|e| error(c, &e.to_string()))?;
        out.push(relocation);
    }
    Ok(out)
}

fn number(c: &mut Cursor<'_>) -> Result<u32, IrError> {
    u32::try_from(c.read_varint()?).map_err(|_| error(c, "data expression integer exceeds u32"))
}

fn string(c: &mut Cursor<'_>, strings: &[ImmStr]) -> Result<ImmStr, IrError> {
    strings
        .get(c.read_usize()?)
        .cloned()
        .ok_or_else(|| error(c, "data expression string index out of range"))
}

fn decode_expr(c: &mut Cursor<'_>, strings: &[ImmStr], depth: usize) -> Result<Expr, IrError> {
    if depth >= 256 {
        return Err(error(c, "data expression nesting exceeds 256"));
    }
    let bits = number(c)?;
    if bits == 0 {
        return Err(error(c, "data expression has zero width"));
    }
    let kind = match c.read_u8()? {
        0 => Kind::Integer(consts::decode_big(c)?),
        1 => Kind::Symbol {
            name: string(c, strings)?,
            addr_space: number(c)?,
        },
        2 => {
            let signed = match c.read_u8()? {
                0 => false,
                1 => true,
                _ => return Err(error(c, "invalid data resize sign flag")),
            };
            Kind::Resize {
                signed,
                value: Box::new(decode_expr(c, strings, depth + 1)?),
            }
        }
        3 => {
            let op = match c.read_u8()? {
                0 => Op::Add,
                1 => Op::Sub,
                2 => Op::Mul,
                3 => Op::And,
                4 => Op::Or,
                5 => Op::Xor,
                6 => Op::Shl,
                7 => Op::LShr,
                8 => Op::AShr,
                9 => Op::UDiv,
                10 => Op::SDiv,
                11 => Op::URem,
                12 => Op::SRem,
                _ => return Err(error(c, "unknown data binary operation")),
            };
            Kind::Binary {
                op,
                lhs: Box::new(decode_expr(c, strings, depth + 1)?),
                rhs: Box::new(decode_expr(c, strings, depth + 1)?),
            }
        }
        4 => Kind::Unsupported(string(c, strings)?),
        _ => return Err(error(c, "unknown data expression tag")),
    };
    Ok(Expr { bits, kind })
}

fn error(c: &Cursor<'_>, message: &str) -> IrError {
    IrError::BinaryDecode {
        offset: c.offset(),
        msg: message.into(),
    }
}
