//! 畸形目录和大端字段用 Mach-O ABI 字节夹具验证，不复用生产 Encoder 的位域编码。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection, ObjectSymbol};

mod macho_composition_validation {
    pub mod raw;
}
use macho_composition_validation::raw::{fixture, word};

fn reject(bytes: &[u8], expected: &str) {
    let before = bytes.to_vec();
    let target = TargetConfig::from_object(bytes).unwrap();
    let error = compose_objects(&target, &[bytes]).unwrap_err().to_string();
    assert!(error.contains(expected), "{error}");
    assert_eq!(bytes, before);
}

#[test]
fn big_endian_32_and_64_local_section_ordinals_and_symbols_rebase() {
    for is_64 in [false, true] {
        let input = fixture(Endianness::Big, is_64, false);
        let target = TargetConfig::from_object(&input.bytes).unwrap();
        let composed = compose_objects(&target, &[&input.bytes, &input.bytes]).unwrap();
        let file = object::File::parse(composed.as_slice()).unwrap();
        assert_eq!(file.endianness(), Endianness::Big);
        let sections: Vec<_> = file.sections().collect();
        assert_eq!(sections.len(), 4);
        for (index, section) in sections
            .iter()
            .enumerate()
            .filter(|(_, s)| s.name().unwrap() == "__data")
        {
            let expected = sections[index - 1].address() + 3;
            assert_eq!(
                u32::from_be_bytes(section.data().unwrap()[..4].try_into().unwrap()) as u64,
                expected
            );
            let (_, relocation) = section.relocations().next().unwrap();
            assert_eq!(
                relocation.target(),
                object::RelocationTarget::Section(sections[index - 1].index())
            );
        }
        assert_eq!(
            file.symbols()
                .filter(|s| s.name().unwrap() == "ltmp0")
                .count(),
            2
        );
    }
}

#[test]
fn big_endian_external_symbol_indices_and_addends_survive_directory_reordering() {
    for is_64 in [false, true] {
        let mut input = fixture(Endianness::Big, is_64, false);
        let tail = input.data_section + if is_64 { 48 } else { 40 };
        word(&mut input.bytes, tail + 12, 2, Endianness::Big);
        word(&mut input.bytes, input.relocations + 8, 4, Endianness::Big);
        word(
            &mut input.bytes,
            input.relocations + 12,
            (2 << 5) | (1 << 4),
            Endianness::Big,
        );
        let target = TargetConfig::from_object(&input.bytes).unwrap();
        let composed = compose_objects(&target, &[&input.bytes, &input.bytes]).unwrap();
        let file = object::File::parse(composed.as_slice()).unwrap();
        for (index, section) in file
            .sections()
            .filter(|s| s.name().unwrap() == "__data")
            .enumerate()
        {
            let (_, relocation) = section.relocations().nth(1).unwrap();
            assert_eq!(
                relocation.target(),
                object::RelocationTarget::Symbol(object::SymbolIndex(index * 2))
            );
            assert_eq!(&section.data().unwrap()[4..8], &[0; 4]);
        }
    }
}

#[test]
fn truncated_subtractor_and_wrong_pair_kind_offset_and_width_are_rejected() {
    let input = fixture(Endianness::Little, true, true);
    for (offset, value, expected) in [
        (input.data_section + 60, 1, "missing Mach-O paired"),
        (input.relocations + 8, 4, "paired relocation offset/width"),
        (
            input.relocations + 12,
            (3u32 << 28) | (3 << 25) | (1 << 27) | 1,
            "matching UNSIGNED",
        ),
        (
            input.relocations + 12,
            (2 << 25) | (1 << 27) | 1,
            "paired relocation offset/width",
        ),
    ] {
        let mut bytes = input.bytes.clone();
        word(&mut bytes, offset, value, Endianness::Little);
        reject(&bytes, expected);
    }
    let mut valid = input.bytes.clone();
    let target = TargetConfig::from_object(&valid).unwrap();
    compose_objects(&target, &[&valid]).unwrap();
    // 第一条配对合法后，下一条字段越界仍只能整体失败。
    word(&mut valid, input.relocations, 7, Endianness::Little);
    word(&mut valid, input.relocations + 8, 7, Endianness::Little);
    reject(&valid, "out-of-bounds");
}

#[test]
fn negative_arm64_addend_is_not_a_symbol_index_and_bad_pairs_are_rejected() {
    let input = fixture(Endianness::Little, true, true);
    let mut bytes = input.bytes.clone();
    word(
        &mut bytes,
        4,
        object::macho::CPU_TYPE_ARM64.0,
        Endianness::Little,
    );
    word(&mut bytes, 8, 0, Endianness::Little);
    word(
        &mut bytes,
        input.relocations + 4,
        (10 << 28) | (2 << 25) | 0x00ff_fffc,
        Endianness::Little,
    );
    word(
        &mut bytes,
        input.relocations + 12,
        (2 << 28) | (2 << 25) | (1 << 27) | (1 << 24),
        Endianness::Little,
    );
    let target = TargetConfig::from_object(&bytes).unwrap();
    let output = compose_objects(&target, &[&bytes, &bytes]).unwrap();
    let object::File::MachO64(file) = object::File::parse(output.as_slice()).unwrap() else {
        unreachable!()
    };
    for section in file.sections().filter(|s| s.name().unwrap() == "__data") {
        let records = section.macho_relocations().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].info(file.endian()).r_symbolnum, 0x00ff_fffc);
    }
    for (offset, value, expected) in [
        (input.data_section + 60, 1, "missing Mach-O paired"),
        (
            input.relocations + 4,
            (10 << 28) | (2 << 25) | (1 << 27),
            "invalid Mach-O ARM64 ADDEND",
        ),
        (
            input.relocations + 12,
            (2 << 25) | (1 << 27),
            "invalid Mach-O ARM64 ADDEND",
        ),
        (
            input.relocations + 12,
            (2 << 28) | (2 << 25) | (1 << 24),
            "malformed Mach-O relocation",
        ),
    ] {
        let mut bad = bytes.clone();
        word(&mut bad, offset, value, Endianness::Little);
        reject(&bad, expected);
    }
}

#[test]
fn missing_scattered_pair_and_bad_base_address_are_read_only_failures() {
    let input = fixture(Endianness::Little, false, false);
    let mut bytes = input.bytes.clone();
    word(
        &mut bytes,
        input.relocations,
        0x8000_0000 | (2 << 28) | (2 << 24),
        Endianness::Little,
    );
    word(&mut bytes, input.relocations + 4, 3, Endianness::Little);
    reject(&bytes, "missing Mach-O scattered PAIR");
    word(
        &mut bytes,
        input.relocations,
        0x8000_0000 | (2 << 28),
        Endianness::Little,
    );
    word(&mut bytes, input.relocations + 4, 4096, Endianness::Little);
    reject(&bytes, "scattered target section");
}

#[test]
fn target_cpu_subtype_capability_bits_and_platform_version_must_match() {
    let input = fixture(Endianness::Little, true, false);
    let target = TargetConfig::from_object(&input.bytes).unwrap();
    let mut bytes = input.bytes.clone();
    word(&mut bytes, 8, 0x8000_0003, Endianness::Little);
    assert!(
        compose_objects(&target, &[&bytes])
            .unwrap_err()
            .to_string()
            .contains("CPU subtype/build version")
    );
}

#[test]
fn large_zero_fill_address_layout_rejects_32_bit_overflow_without_allocating_data() {
    let mut input = fixture(Endianness::Little, false, false);
    word(
        &mut input.bytes,
        input.data_section + 36,
        0x8000_0000,
        Endianness::Little,
    );
    word(
        &mut input.bytes,
        input.data_section + 52,
        0,
        Endianness::Little,
    );
    word(
        &mut input.bytes,
        input.data_section + 56,
        object::macho::S_ZEROFILL.0 as u32,
        Endianness::Little,
    );
    let target = TargetConfig::from_object(&input.bytes).unwrap();
    let before = input.bytes.clone();
    assert!(
        compose_objects(&target, &[&input.bytes, &input.bytes])
            .unwrap_err()
            .to_string()
            .contains("address/file offset carrier")
    );
    assert_eq!(input.bytes, before);
}

#[test]
fn raw_symbol_and_load_command_semantics_are_not_silently_dropped() {
    let input = fixture(Endianness::Little, true, false);
    for (offset, value, expected) in [
        (28, 1, "reserved header"),
        (input.data_section + 68, 1, "reserved fields"),
        (
            input.data_section
                + std::mem::size_of::<object::macho::Section64<object::LittleEndian>>(),
            object::macho::LC_UUID.0,
            "unsupported Mach-O load command",
        ),
    ] {
        let mut bytes = input.bytes.clone();
        word(&mut bytes, offset, value, Endianness::Little);
        reject(&bytes, expected);
    }
    // 两条普通记录指向同一字段，必须由完整原始目录发现冲突。
    let mut overlap = input.bytes.clone();
    word(&mut overlap, input.data_section + 60, 2, Endianness::Little);
    let first = overlap[input.relocations..input.relocations + 8].to_vec();
    overlap[input.relocations + 8..input.relocations + 16].copy_from_slice(&first);
    reject(&overlap, "overlapping");
    let mut stab = input.bytes.clone();
    stab[input.symbols + 4] = 0xf0;
    reject(&stab, "unsupported Mach-O STAB type");
    let mut indirect = input.bytes.clone();
    indirect[input.symbols + 4] = object::macho::N_INDR.0;
    indirect[input.symbols + 5] = 0;
    reject(&indirect, "empty Mach-O alias");
}

#[test]
fn output_section_ordinal_limit_and_complete_weak_section_selection_are_explicit() {
    let input = fixture(Endianness::Little, true, false);
    let target = TargetConfig::from_object(&input.bytes).unwrap();
    let inputs = vec![input.bytes.as_slice(); 128];
    assert!(
        compose_objects(&target, &inputs)
            .unwrap_err()
            .to_string()
            .contains("255 section")
    );
    let mut weak = input.bytes.clone();
    weak[input.symbols + 4] |= 1;
    weak[input.symbols + 6] = object::macho::N_WEAK_DEF.0 as u8;
    // 本夹具只引用基地址别名，输家的内部偏移另有明确拒绝用例。
    word(&mut weak, input.relocations - 8, 0, Endianness::Little);
    let weak_target = TargetConfig::from_object(&weak).unwrap();
    let composed = compose_objects(&weak_target, &[&weak, &weak]).unwrap();
    let selected = object::File::parse(composed.as_slice()).unwrap();
    assert_eq!(
        selected
            .sections()
            .filter(|s| s.name().unwrap() == "__text")
            .map(|s| s.size())
            .sum::<u64>(),
        16
    );
    let singleton = compose_objects(&weak_target, &[&weak]).unwrap();
    let file = object::File::parse(singleton.as_slice()).unwrap();
    assert!(
        file.symbols()
            .find(|s| s.name().unwrap() == "ltmp0")
            .unwrap()
            .is_weak()
    );
    let mut common = input.bytes.clone();
    common[input.symbols + 4] = 1;
    common[input.symbols + 5] = 0;
    word(&mut common, input.symbols + 8, 32, Endianness::Little);
    for pair in [
        [weak.as_slice(), common.as_slice()],
        [common.as_slice(), weak.as_slice()],
    ] {
        let output = compose_objects(&weak_target, &pair).unwrap();
        let file = object::File::parse(output.as_slice()).unwrap();
        let symbol = file
            .symbols()
            .find(|s| s.name().unwrap() == "ltmp0")
            .unwrap();
        assert!(symbol.is_weak() && !symbol.is_common());
    }
}

#[test]
fn default_target_configuration_composes_its_own_empty_object() {
    let target = TargetConfig::new(
        object::BinaryFormat::MachO,
        object::Architecture::X86_64,
        Endianness::Little,
    )
    .unwrap();
    let bytes = target.to_object().unwrap();
    let composed = compose_objects(&target, &[&bytes]).unwrap();
    let file = object::File::parse(composed.as_slice()).unwrap();
    assert_eq!(file.sections().count(), 0);
}
