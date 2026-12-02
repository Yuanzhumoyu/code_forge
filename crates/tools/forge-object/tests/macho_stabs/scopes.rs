//! 按公开 nlist 编码区分 GNU 成员偏移与 Darwin 本地 common 地址，不依赖宿主位宽。
use super::*;

#[test]
fn common_members_and_local_end_addresses_keep_their_roles_in_container_matrix() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let mut padding = base.bytes.clone();
            let name = padding
                .windows(8)
                .position(|bytes| bytes == b"payload\0")
                .unwrap();
            padding[name..name + 7].copy_from_slice(b"padding");
            for local in [false, true] {
                for named in [false, true] {
                    let owner = if named { "payload" } else { "local_block" };
                    // 无普通名字的本地块由 ECOML 提供地址；GNU 块必须具有普通链接符号。
                    if !named && !local {
                        continue;
                    }
                    let records = vec![
                        entry("source.f", 0x64, 0, 0, 0),
                        entry(owner, 0xe2, 0, 0, 0),
                        entry("first:V1", 0x20, 0, 0, 0),
                        entry("ns::second:V1", 0x80, 0, 0, 4),
                        entry("second", 0xfe, 0, 0, 2),
                        entry("third:V1", 0xe8, 0, 0, 6),
                        if local {
                            entry("", 0xe8, 2, 0, 16)
                        } else {
                            entry(owner, 0xe4, 2, 0, 0)
                        },
                        entry("", 0x64, 0, 0, 0),
                    ];
                    let input = raw::insert(&base.bytes, &records);
                    let before = input.clone();
                    let target = TargetConfig::from_object(&input).unwrap();
                    let output = compose_objects(&target, &[&padding, &input]).unwrap();
                    let file = object::File::parse(output.as_slice()).unwrap();
                    let data = file.symbol_by_name("payload").unwrap();
                    let mut expected = records.clone();
                    expected[0].value = data.address();
                    expected[0].other = data.section_index().unwrap().0 as u8;
                    expected[6].other = data.section_index().unwrap().0 as u8;
                    if local {
                        expected[6].value = data.address();
                    }
                    assert_eq!(
                        debug(&output),
                        expected,
                        "{endian:?}, is64={is_64}, local={local}"
                    );
                    let again = compose_objects(&target, &[&output]).unwrap();
                    assert_eq!(debug(&again), expected);
                    assert_eq!(input, before);
                }
            }
        }
    }
}

#[test]
fn malformed_common_and_include_scopes_fail_without_mutating_inputs() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let begin = entry("payload", 0xe2, 0, 0, 0);
            for (records, expected) in [
                (vec![begin.clone(), begin.clone()], "nested"),
                (vec![begin.clone()], "unclosed"),
                (vec![entry("payload", 0xe4, 0, 0, 0)], "orphan"),
                (
                    vec![begin.clone(), entry("other", 0xe4, 0, 0, 0)],
                    "inconsistent",
                ),
                (
                    vec![begin.clone(), entry("payload", 0xe4, 1, 0, 0)],
                    "section differs",
                ),
                (
                    vec![begin.clone(), entry("", 0xe8, 2, 0, 17)],
                    "address differs",
                ),
                (
                    vec![
                        begin.clone(),
                        entry("var:V1", 0x20, 0, 0, 9),
                        entry("", 0xe4, 0, 0, 0),
                    ],
                    "member exceeds",
                ),
                (
                    vec![
                        begin.clone(),
                        entry("var:V1", 0x80, 0, 0, 7),
                        entry("", 0xfe, 0, 0, 2),
                        entry("", 0xe4, 0, 0, 0),
                    ],
                    "length exceeds",
                ),
                (
                    vec![begin.clone(), entry("func:F1", 0x24, 1, 0, 0)],
                    "function start",
                ),
                (
                    vec![entry("missing", 0xe2, 0, 0, 0), entry("", 0xe4, 0, 0, 0)],
                    "no link symbol",
                ),
                (
                    vec![
                        entry("header.h", 0x82, 0, 0, 7),
                        entry("next.c", 0x64, 0, 0, 0),
                    ],
                    "unclosed",
                ),
                (vec![entry("", 0x82, 0, 0, 7)], "include name"),
                (vec![entry("", 0xc2, 0, 0, 7)], "include name"),
            ] {
                let input = raw::insert(&base.bytes, &records);
                let before = input.clone();
                let target = TargetConfig::from_object(&input).unwrap();
                let error = compose_objects(&target, &[&input]).unwrap_err().to_string();
                assert!(error.contains(expected), "{expected}: {error}");
                assert_eq!(input, before);
            }
        }
    }
}

#[test]
fn nested_headers_keep_checksums_type_numbers_and_order_through_recomposition() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let records = vec![
                entry("source.c", 0x64, 0, 0, 0),
                entry("outer.h", 0x82, 0, 0, 0x1234),
                entry("ns::Outer:T(1,1)=s4;", 0x80, 0, 0, 0),
                entry("inner.h", 0x82, 0, 0, 0x5678),
                entry("ns::Inner:t(2,1)=r(2,1);0;1;", 0x80, 0, 0, 0),
                entry("", 0xa2, 0, 0, 0),
                entry("", 0xa2, 0, 0, 0),
                entry("", 0x64, 0, 0, 0),
                entry("second.c", 0x64, 0, 0, 0),
                entry("outer.h", 0xc2, 0, 0, 0x1234),
                entry("inner.h", 0xc2, 0, 0, 0x5678),
                entry("Alias:t(0,1)=(2,1)", 0x80, 0, 0, 0),
                entry("", 0x64, 0, 0, 0),
            ];
            let input = raw::insert(&base.bytes, &records);
            let target = TargetConfig::from_object(&input).unwrap();
            let output = compose_objects(&target, &[&input]).unwrap();
            assert_eq!(debug(&output), records);
            let again = compose_objects(&target, &[&output]).unwrap();
            assert_eq!(debug(&again), records);
        }
    }
}
