//! DWARF5 范围列表使用最终机器区间及目标宽度的重定位。
use super::die::Attribute;
use super::scopes::CodeRange;
use super::types::{ByteOrder, ExpressionEncoding};
use code_forge::forge_object::DebugRelocation;

pub(super) struct RangeLists {
    encoding: ExpressionEncoding,
    bytes: Vec<u8>,
    relocations: Vec<DebugRelocation>,
}

impl RangeLists {
    pub fn new(encoding: ExpressionEncoding) -> Result<Self, String> {
        if !(1..=8).contains(&encoding.address_bytes) {
            return Err("DWARF range address exceeds the relocation carrier".into());
        }
        let version = match encoding.byte_order {
            ByteOrder::Little => 5u16.to_le_bytes(),
            ByteOrder::Big => 5u16.to_be_bytes(),
        };
        let mut bytes = vec![0; 4];
        bytes.extend(version);
        bytes.extend([encoding.address_bytes, 0]); // 不使用段选择器。
        bytes.extend([0; 4]); // 无偏移表，DIE 使用 DW_FORM_sec_offset。
        Ok(Self {
            encoding,
            bytes,
            relocations: Vec::new(),
        })
    }

    pub fn attributes(
        &mut self,
        symbol: &str,
        ranges: &[CodeRange],
    ) -> Result<Vec<(u64, Attribute)>, String> {
        if symbol.is_empty() || symbol.as_bytes().contains(&0) {
            return Err("invalid range function identity".into());
        }
        let max = u64::MAX >> (64 - u32::from(self.encoding.address_bytes) * 8);
        let mut previous = None;
        for range in ranges {
            if range.begin >= range.end
                || range.end > max
                || previous.is_some_and(|end| range.begin < end)
            {
                return Err(
                    "debug ranges are empty, overlapping, unordered or outside the target carrier"
                        .into(),
                );
            }
            i64::try_from(range.begin)
                .map_err(|_| "debug range start exceeds relocation addend capacity")?;
            previous = Some(range.end);
        }
        if let [range] = ranges {
            return Ok(vec![
                (
                    0x11,
                    Attribute::Address {
                        symbol: symbol.into(),
                        addend: range.begin as i64,
                    },
                ),
                (0x12, Attribute::Unsigned(range.end - range.begin)),
            ]);
        }
        let offset = i64::try_from(self.bytes.len())
            .map_err(|_| "range list section offset exceeds its carrier")?;
        // 空作用域显式使用空列表；省略范围会让调试器把父作用域的区间
        // 错当作没有机器码的子作用域范围。
        for range in ranges {
            self.bytes.push(0x07); // DW_RLE_start_length
            self.relocations.push(DebugRelocation::address(
                self.bytes.len(),
                self.encoding.address_bytes,
                symbol,
                range.begin as i64,
            ));
            self.bytes.resize(
                self.bytes.len() + usize::from(self.encoding.address_bytes),
                0,
            );
            uleb(&mut self.bytes, range.end - range.begin);
        }
        self.bytes.push(0); // DW_RLE_end_of_list
        Ok(vec![(
            0x55,
            Attribute::SectionOffset {
                section: ".debug_rnglists".into(),
                addend: offset,
            },
        )])
    }

    pub fn finish(mut self) -> Result<(Vec<u8>, Vec<DebugRelocation>), String> {
        let length = u32::try_from(self.bytes.len() - 4)
            .ok()
            .filter(|length| *length < 0xfffffff0)
            .ok_or("DWARF32 range list contribution capacity exceeded")?;
        self.bytes[..4].copy_from_slice(&match self.encoding.byte_order {
            ByteOrder::Little => length.to_le_bytes(),
            ByteOrder::Big => length.to_be_bytes(),
        });
        Ok((self.bytes, self.relocations))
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
mod tests {
    use super::super::test_decode::{fixed, leb};
    use super::*;
    use code_forge::forge_object::DebugTarget;

    #[test]
    fn noncontiguous_and_empty_lists_preserve_target_encoding_and_independent_relocations() {
        for address_bytes in 1..=8 {
            for byte_order in [ByteOrder::Little, ByteOrder::Big] {
                let mut lists = RangeLists::new(ExpressionEncoding {
                    address_bytes,
                    byte_order,
                    has_frame_base: false,
                })
                .unwrap();
                let attributes = lists
                    .attributes(
                        "callee",
                        &[
                            CodeRange { begin: 3, end: 17 },
                            CodeRange {
                                begin: 29,
                                end: 231,
                            },
                        ],
                    )
                    .unwrap();
                let [(0x55, Attribute::SectionOffset { section, addend })] = attributes.as_slice()
                else {
                    panic!("expected range-list reference");
                };
                assert_eq!(section, ".debug_rnglists");
                assert_eq!(*addend, 12);
                let empty = lists.attributes("callee", &[]).unwrap();
                let [
                    (
                        0x55,
                        Attribute::SectionOffset {
                            addend: empty_offset,
                            ..
                        },
                    ),
                ] = empty.as_slice()
                else {
                    panic!("expected empty-list reference");
                };
                let (bytes, relocations) = lists.finish().unwrap();
                assert_eq!(fixed(&bytes[..4], byte_order), (bytes.len() - 4) as u64);
                assert_eq!(fixed(&bytes[4..6], byte_order), 5);
                assert_eq!(bytes[6], address_bytes);
                assert_eq!(&bytes[7..12], &[0; 5]);
                let mut at = 12;
                for (range, relocation) in [
                    (CodeRange { begin: 3, end: 17 }, &relocations[0]),
                    (
                        CodeRange {
                            begin: 29,
                            end: 231,
                        },
                        &relocations[1],
                    ),
                ] {
                    assert_eq!(bytes[at], 7);
                    at += 1;
                    assert_eq!(relocation.offset, at);
                    assert_eq!(relocation.width, address_bytes);
                    assert_eq!(relocation.target, DebugTarget::Symbol("callee".into()));
                    assert_eq!(relocation.addend, range.begin as i64);
                    assert!(
                        bytes[at..at + usize::from(address_bytes)]
                            .iter()
                            .all(|byte| *byte == 0)
                    );
                    at += usize::from(address_bytes);
                    assert_eq!(leb(&bytes, &mut at, false), range.end - range.begin);
                }
                assert_eq!(bytes[at], 0);
                at += 1;
                assert_eq!(*empty_offset, at as i64);
                assert_eq!(&bytes[at..], &[0]);
            }
        }
    }

    #[test]
    fn contiguous_ranges_use_low_high_pc_and_invalid_ranges_never_publish() {
        let mut lists = RangeLists::new(ExpressionEncoding {
            address_bytes: 3,
            byte_order: ByteOrder::Big,
            has_frame_base: false,
        })
        .unwrap();
        let attributes = lists
            .attributes(
                "function",
                &[CodeRange {
                    begin: 123,
                    end: 8192,
                }],
            )
            .unwrap();
        assert!(
            matches!(&attributes[0], (0x11, Attribute::Address { symbol, addend: 123 }) if symbol == "function")
        );
        assert!(matches!(&attributes[1], (0x12, Attribute::Unsigned(8069))));
        for invalid in [
            vec![CodeRange { begin: 1, end: 1 }],
            vec![CodeRange { begin: 2, end: 1 }],
            vec![CodeRange {
                begin: 0,
                end: 0x1000000,
            }],
            vec![
                CodeRange { begin: 2, end: 4 },
                CodeRange { begin: 3, end: 8 },
            ],
        ] {
            assert!(lists.attributes("function", &invalid).is_err());
        }
        let (bytes, relocations) = lists.finish().unwrap();
        assert_eq!(bytes.len(), 12);
        assert!(relocations.is_empty());
    }
}
