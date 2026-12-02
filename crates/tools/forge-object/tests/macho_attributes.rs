//! 手写 Mach-O 头／命令作为参照，不让同源编解码掩盖平台信息丢失。
use forge_object::target::{Architecture, BinaryFormat, Endianness, MachOBuildVersion};
use forge_object::{ObjectWriter, TargetConfig};
use object::Object;

fn word(bytes: &mut Vec<u8>, value: u32, big: bool) {
    bytes.extend_from_slice(&if big {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    });
}

fn fixture(cpu: u32, subtype: u32, wide: bool, big: bool, commands: &[u8], count: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in [
        if wide { 0xfeed_facf } else { 0xfeed_face },
        cpu,
        subtype,
        1,
        count,
        commands.len() as u32,
        0,
    ] {
        word(&mut bytes, value, big);
    }
    if wide {
        word(&mut bytes, 0, big);
    }
    bytes.extend_from_slice(commands);
    bytes
}

fn build_command(big: bool, platform: u32, tools: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in [
        0x32,
        24 + tools.len() as u32 * 4,
        platform,
        0x000d_0207,
        0x0011_0309,
        tools.len() as u32 / 2,
    ] {
        word(&mut bytes, value, big);
    }
    for &tool in tools {
        word(&mut bytes, tool, big);
    }
    bytes
}

fn read_word(bytes: &[u8], offset: usize, big: bool) -> u32 {
    let value = bytes[offset..offset + 4].try_into().unwrap();
    if big {
        u32::from_be_bytes(value)
    } else {
        u32::from_le_bytes(value)
    }
}

#[test]
fn platform_and_full_cpu_subtype_survive_import_and_export() {
    for (cpu, subtype, wide, big, arch) in [
        (7, 3, false, false, Architecture::I386),
        (0x0100_0007, 3, true, false, Architecture::X86_64),
        (18, 0, false, true, Architecture::PowerPc),
        (0x0100_0012, 0, true, true, Architecture::PowerPc64),
        (0x0200_000c, 1, false, false, Architecture::Aarch64_Ilp32),
        (0x0100_000c, 0x8000_0002, true, false, Architecture::Aarch64),
    ] {
        // 未知平台号仍是显式对象事实，不以 Forge 的平台名单截断扩展性。
        for platform in [1, 7, 0x1234] {
            let command = build_command(big, platform, &[]);
            let input = fixture(cpu, subtype, wide, big, &command, 1);
            let config = TargetConfig::from_object(&input).unwrap();
            assert_eq!(config.architecture(), arch);
            let attributes = config.macho_attributes().unwrap();
            assert_eq!(attributes.cpu_subtype.0, subtype);
            let build = attributes.build_version.unwrap();
            assert_eq!(build.platform.0, platform);
            assert_eq!(build.minos.0, 0x000d_0207);
            assert_eq!(build.sdk.0, 0x0011_0309);
            let mut writer = ObjectWriter::new(&config).unwrap();
            writer.add_data("payload", &[1, 3, 5], 1).unwrap();
            let output = writer.write_to_vec().unwrap();
            assert_eq!(TargetConfig::from_object(&output).unwrap(), config);
            assert_eq!(read_word(&output, 8, big), subtype);
            assert_eq!(
                object::File::parse(output.as_slice()).unwrap().is_64(),
                wide
            );
            let mut offset = if wide { 32 } else { 28 };
            let mut found = 0;
            for _ in 0..read_word(&output, 16, big) {
                let size = read_word(&output, offset + 4, big) as usize;
                if read_word(&output, offset, big) == 0x32 {
                    assert_eq!(&output[offset..offset + size], command);
                    found += 1;
                }
                offset += size;
            }
            assert_eq!(found, 1);
        }
    }
}

#[test]
fn malformed_or_unrepresentable_commands_are_rejected() {
    let valid = build_command(false, 1, &[]);
    let duplicate = [valid.as_slice(), valid.as_slice()].concat();
    assert!(TargetConfig::from_object(&fixture(7, 3, false, false, &duplicate, 2)).is_err());
    let tools = build_command(false, 1, &[3, 0x0001_0203]);
    assert!(TargetConfig::from_object(&fixture(7, 3, false, false, &tools, 1)).is_err());
    for len in 0..valid.len() {
        assert!(TargetConfig::from_object(&fixture(7, 3, false, false, &valid[..len], 1)).is_err());
    }
    let mut legacy = Vec::new();
    for value in [0x24, 16, 0x000a_0000, 0] {
        word(&mut legacy, value, false);
    }
    assert!(TargetConfig::from_object(&fixture(7, 3, false, false, &legacy, 1)).is_err());
}

#[test]
fn explicit_platform_is_part_of_target_identity() {
    let plain =
        TargetConfig::new(BinaryFormat::MachO, Architecture::I386, Endianness::Little).unwrap();
    let mut attributes = plain.macho_attributes().unwrap();
    assert!(attributes.build_version.is_none());
    attributes.build_version = Some(MachOBuildVersion {
        platform: object::macho::PLATFORM_MACOS,
        minos: object::macho::Version::new(13, 2, 7),
        sdk: object::macho::Version::new(0, 0, 0),
    });
    let versioned = plain.clone().with_macho_attributes(attributes).unwrap();
    assert_ne!(plain, versioned);
    let elf = TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    assert!(elf.with_macho_attributes(attributes).is_err());
}
