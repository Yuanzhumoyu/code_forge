//! 对象重定位契约是可传输数据；不需要运行时回调或按 ISA 名补查另一份目录。
use super::codec::{Reader, Writer};
use forge_abi_model::{LinkBitRange, LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};

pub(super) fn encode(w: &mut Writer, table: &LinkRelocTable) -> Result<(), String> {
    table.validate().map_err(|error| error.to_string())?;
    w.count(table.entries().len())?;
    for entry in table.entries() {
        w.text(entry.format.as_str())?;
        w.text(&entry.name)?;
        match &entry.encoding {
            LinkEncoding::Integer {} => w.u32(0),
            LinkEncoding::Native { rtype, clear_bits }
            | LinkEncoding::Anchored {
                rtype, clear_bits, ..
            } => {
                w.u32(if matches!(entry.encoding, LinkEncoding::Anchored { .. }) {
                    2
                } else {
                    1
                });
                w.u32(*rtype);
                w.count(clear_bits.len())?;
                for range in clear_bits {
                    w.u32(range.start);
                    w.u32(range.width);
                }
                if let LinkEncoding::Anchored { anchor, offset, .. } = &entry.encoding {
                    w.text(anchor)?;
                    w.u64(u64::from_le_bytes(offset.to_le_bytes()));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn decode(r: &mut Reader<'_>) -> Result<LinkRelocTable, String> {
    let count = r.count(12)?;
    r.allocate::<LinkReloc>(count)?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let format = LinkFormat::parse(&r.text()?).ok_or("unknown artifact object format")?;
        let name = r.text()?;
        let tag = r.u32()?;
        let encoding = match tag {
            0 => LinkEncoding::Integer {},
            1 | 2 => {
                let rtype = r.u32()?;
                let count = r.count(8)?;
                r.allocate::<LinkBitRange>(count)?;
                let mut clear_bits = Vec::new();
                for _ in 0..count {
                    clear_bits.push(LinkBitRange {
                        start: r.u32()?,
                        width: r.u32()?,
                    });
                }
                if tag == 2 {
                    LinkEncoding::Anchored {
                        rtype,
                        clear_bits,
                        anchor: r.text()?,
                        offset: i64::from_le_bytes(r.u64()?.to_le_bytes()),
                    }
                } else {
                    LinkEncoding::Native { rtype, clear_bits }
                }
            }
            _ => return Err("unknown artifact object encoding".into()),
        };
        entries.push(LinkReloc {
            format,
            name,
            encoding,
        });
    }
    let table = LinkRelocTable::new(entries);
    table.validate().map_err(|error| error.to_string())?;
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_wire_matches_independent_bytes_and_rejects_incomplete_records() {
        let table = LinkRelocTable::new(vec![
            LinkReloc {
                format: LinkFormat::Elf,
                name: "upper".into(),
                encoding: LinkEncoding::Native {
                    rtype: 23,
                    clear_bits: vec![LinkBitRange {
                        start: 12,
                        width: 20,
                    }],
                },
            },
            LinkReloc {
                format: LinkFormat::Elf,
                name: "lower".into(),
                encoding: LinkEncoding::Anchored {
                    rtype: 24,
                    clear_bits: vec![LinkBitRange {
                        start: 20,
                        width: 12,
                    }],
                    anchor: "upper".into(),
                    offset: -4,
                },
            },
        ]);
        // 独立按公开协议排列字段；i64 距离必须保留负号，不经宿主 usize 转换。
        let mut expected = Vec::new();
        let word = |bytes: &mut Vec<u8>, value: u32| bytes.extend_from_slice(&value.to_le_bytes());
        let string = |bytes: &mut Vec<u8>, value: &str| {
            word(bytes, value.len() as u32);
            bytes.extend_from_slice(value.as_bytes());
        };
        word(&mut expected, 2);
        string(&mut expected, "elf");
        string(&mut expected, "upper");
        for value in [1, 23, 1, 12, 20] {
            word(&mut expected, value);
        }
        string(&mut expected, "elf");
        string(&mut expected, "lower");
        for value in [2, 24, 1, 20, 12] {
            word(&mut expected, value);
        }
        string(&mut expected, "upper");
        expected.extend_from_slice(&(-4i64).to_le_bytes());
        let mut writer = Writer::new(b"FGOBJ001");
        encode(&mut writer, &table).unwrap();
        let frame = writer.finish().unwrap();
        assert_eq!(&frame[12..], expected);
        let mut reader = Reader::new(&frame, b"FGOBJ001").unwrap();
        assert_eq!(decode(&mut reader).unwrap(), table);
        reader.finish().unwrap();
        for length in 12..frame.len() {
            let mut reader = Reader::new(&frame[..length], b"FGOBJ001").unwrap();
            assert!(decode(&mut reader).is_err(), "truncated at {length}");
        }
        let mut bad = frame.clone();
        let end = bad.len();
        bad[end - 8..].fill(0);
        assert!(decode(&mut Reader::new(&bad, b"FGOBJ001").unwrap()).is_err());
    }
}
