//! 字段编码请求只携带数学值和字节；指针宽度、寄存器宽度与宿主端序都不参与推导。
use super::codec::{Reader, Writer};
use crate::RelocKind;
use forge_ir::Endianness;

const MAGIC: &[u8; 8] = b"FGREL001";

pub fn encode_relocation_request(
    handle: u64,
    field: &[u8],
    kind: RelocKind,
    semantic: &str,
    value: i128,
    endian: Endianness,
) -> Result<Vec<u8>, String> {
    kind.validate().map_err(|e| e.to_string())?;
    if handle == 0
        || field.is_empty()
        || u32::try_from(field.len()).ok() != Some(kind.width_bytes())
    {
        return Err("invalid relocation capability request".into());
    }
    let mut w = Writer::new(MAGIC);
    w.u64(handle);
    let (tag, width, adjustment) = kind.wire_parts();
    w.u32(tag);
    w.u32(width);
    w.u32(i32::from(adjustment) as u32);
    w.u32(match endian {
        Endianness::Little => 0,
        Endianness::Big => 1,
    });
    w.blob(&value.to_le_bytes())?;
    w.text(semantic)?;
    w.blob(field)?;
    w.finish()
}

pub(super) struct Request<'a> {
    pub handle: u64,
    pub field: &'a [u8],
    pub kind: RelocKind,
    pub semantic: String,
    pub value: i128,
    pub endian: Endianness,
}

pub(super) fn decode(bytes: &[u8]) -> Result<Request<'_>, String> {
    let mut r = Reader::new(bytes, MAGIC)?;
    let handle = r.u64()?;
    let tag = r.u32()?;
    let width = r.u32()?;
    let adjustment = r.u32()? as i32;
    let kind = RelocKind::from_wire_parts(
        tag,
        width,
        i8::try_from(adjustment).map_err(|_| "invalid relocation adjustment")?,
    )
    .map_err(|e| e.to_string())?;
    let endian = match r.u32()? {
        0 => Endianness::Little,
        1 => Endianness::Big,
        _ => return Err("invalid relocation endianness".into()),
    };
    // i128 是数学值的载体，不是目标字段宽度；宽于 16 字节的字段仍可由后端编码。
    let value = i128::from_le_bytes(
        r.blob()?
            .try_into()
            .map_err(|_| "invalid relocation value")?,
    );
    let semantic = r.text()?;
    let field = r.blob()?;
    if handle == 0 || field.is_empty() || u32::try_from(field.len()).ok() != Some(width) {
        return Err("invalid relocation capability request".into());
    }
    r.finish()?;
    Ok(Request {
        handle,
        field,
        kind,
        semantic,
        value,
        endian,
    })
}
