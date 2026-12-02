//! 弱atom选择的格式边界独立于ISA执行，32/64位与大小端都使用原始字节输入。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection, ObjectSymbol};
#[path = "macho_composition_validation/raw.rs"]
mod raw;

#[test]
fn complete_weak_sections_coalesce_with_local_base_references_in_all_containers() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let mut fixture = raw::fixture(endian, is_64, false);
            fixture.bytes[fixture.symbols + 4] |= 1;
            let flag = object::macho::N_WEAK_DEF.0;
            fixture.bytes[fixture.symbols + 6..fixture.symbols + 8].copy_from_slice(&if endian
                == Endianness::Little
            {
                flag.to_le_bytes()
            } else {
                flag.to_be_bytes()
            });
            raw::word(&mut fixture.bytes, fixture.relocations - 8, 0, endian);
            let target = TargetConfig::from_object(&fixture.bytes).unwrap();
            let output = compose_objects(&target, &[&fixture.bytes, &fixture.bytes]).unwrap();
            let file = object::File::parse(output.as_slice()).unwrap();
            assert_eq!(
                file.sections()
                    .filter(|s| s.name().unwrap() == "__text")
                    .map(|s| s.size())
                    .sum::<u64>(),
                16
            );
            assert_eq!(
                file.symbols()
                    .filter(|s| s.name().unwrap() == "ltmp0")
                    .count(),
                1
            );
            let expected = file
                .symbols()
                .find(|s| s.name().unwrap() == "ltmp0")
                .unwrap()
                .address();
            for section in file.sections().filter(|s| s.name().unwrap() == "__data") {
                let array = section.data().unwrap()[..4].try_into().unwrap();
                let value = if endian == Endianness::Little {
                    u32::from_le_bytes(array)
                } else {
                    u32::from_be_bytes(array)
                };
                assert_eq!(u64::from(value), expected);
            }
        }
    }
}

#[test]
fn surviving_reference_to_discarded_interior_has_no_invented_identity() {
    let mut fixture = raw::fixture(Endianness::Little, true, false);
    fixture.bytes[fixture.symbols + 4] |= 1;
    fixture.bytes[fixture.symbols + 6] = object::macho::N_WEAK_DEF.0 as u8;
    let target = TargetConfig::from_object(&fixture.bytes).unwrap();
    let before = fixture.bytes.clone();
    assert!(
        compose_objects(&target, &[&fixture.bytes, &fixture.bytes])
            .unwrap_err()
            .to_string()
            .contains("discarded interior atom")
    );
    assert_eq!(fixture.bytes, before);
}

#[test]
fn weak_concat_requires_boundaries_while_literals_use_record_boundaries() {
    let mut fixture = raw::fixture(Endianness::Little, true, false);
    fixture.bytes[fixture.symbols + 4] |= 1;
    fixture.bytes[fixture.symbols + 6] = object::macho::N_WEAK_DEF.0 as u8;
    raw::word(
        &mut fixture.bytes,
        fixture.symbols + 8,
        4,
        Endianness::Little,
    );
    let target = TargetConfig::from_object(&fixture.bytes).unwrap();
    assert!(
        compose_objects(&target, &[&fixture.bytes, &fixture.bytes])
            .unwrap_err()
            .to_string()
            .contains("atom boundary")
    );
    raw::word(
        &mut fixture.bytes,
        fixture.symbols + 8,
        0,
        Endianness::Little,
    );
    // cstring 由记录而非符号切分；零字节输入表示多个相同空字符串，
    // 内容应去重为一条，同时弱名字仍按独立符号规则选出唯一胜者。
    let text = fixture.data_section - 80;
    raw::word(
        &mut fixture.bytes,
        text + 64,
        object::macho::S_CSTRING_LITERALS.0 as u32,
        Endianness::Little,
    );
    let output = compose_objects(&target, &[&fixture.bytes, &fixture.bytes]).unwrap();
    let file = object::File::parse(output.as_slice()).unwrap();
    assert_eq!(
        file.sections()
            .filter(|s| s.name().unwrap() == "__text")
            .map(|s| s.size())
            .sum::<u64>(),
        1
    );
    assert_eq!(
        file.symbols()
            .filter(|s| s.name().unwrap() == "ltmp0")
            .count(),
        1
    );
}
