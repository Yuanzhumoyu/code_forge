//! rustc 已解析目标与 Forge 对象层的边界，不再二次解释 target triple。

use crate::prelude::{IrError, Session, TargetConfig};
mod macho;

pub(crate) fn for_session(
    sess: &Session,
    isa: &str,
    abi: &forge_abi::AbiRegistry,
) -> Result<TargetConfig, IrError> {
    let (arch, sub) = sess
        .target
        .object_architecture(&sess.internal_target_features)
        .ok_or_else(|| IrError::Unsupported("rustc target has no object architecture".into()))?;
    let format = sess.target.binary_format.to_object();
    let endian = match sess.target.endian {
        rustc_abi::Endian::Little => crate::rustc_object::Endianness::Little,
        rustc_abi::Endian::Big => crate::rustc_object::Endianness::Big,
    };
    let build_version = if format == crate::rustc_object::BinaryFormat::MachO {
        Some(macho::build_version(
            &sess.target.os,
            &sess.target.env,
            sess.apple_deployment_target(),
        )?)
    } else {
        None
    };
    // 机器 ABI 的规范名称由固定 rustc 提供；目录来自同一编译请求的快照。
    // object 枚举通过标准头跨版本传输，ISA/约定与特性位只在绑定数据中声明。
    let conv = abi
        .resolve_frontend(isa, &sess.opts.target_triple.to_string(), "rustc", "C")
        .map_err(|error| IrError::Unsupported(error.to_string()))?;
    let binding = abi
        .binding(isa, &conv)
        .ok_or_else(|| IrError::Unsupported("selected object ABI binding is absent".into()))?;
    let features: Vec<_> = sess
        .internal_target_features
        .iter()
        .map(|feature| feature.as_str().to_string())
        .collect();
    let flags = declared_flags(
        binding,
        format,
        sess.target.llvm_abiname.desc(),
        features.iter().map(String::as_str),
    )?;
    // GNU property、COFF @feat.00 和 arm64e 的认证能力位仍待接入。
    // 不复制 rustc 元数据对象的保护标记：无代码元数据的声明不证明本对象机器码能力。
    // 不根据 ISA 名称补默认 ABI，也不能据此宣称该目标已支持完整链接。
    from_header(format, arch, sub, endian, flags, build_version)
}

fn declared_flags<'a>(
    binding: &forge_abi::AbiBinding,
    format: crate::rustc_object::BinaryFormat,
    target_abi: &str,
    features: impl IntoIterator<Item = &'a str>,
) -> Result<crate::rustc_object::FileFlags, IrError> {
    use crate::rustc_object::{BinaryFormat, FileFlags};
    // 这里只解释对象格式的标准字段，不分派架构，也不维护后端清单。
    let key = match format {
        BinaryFormat::Elf => "elf",
        BinaryFormat::Coff => "coff",
        BinaryFormat::MachO => "macho",
        BinaryFormat::Xcoff => "xcoff",
        _ => {
            return Err(IrError::Unsupported(
                "unsupported object flags format".into(),
            ));
        }
    };
    let Some(declaration) = binding.object.get(key) else {
        return if target_abi.is_empty() {
            Ok(FileFlags::None)
        } else {
            Err(IrError::Unsupported(format!(
                "{}/{} has no {key} object declaration for target ABI `{target_abi}`",
                binding.isa, binding.conv
            )))
        };
    };
    let bits = declaration
        .resolve(target_abi, features)
        .map_err(|error| IrError::Unsupported(error.to_string()))?;
    let narrow = || {
        u16::try_from(bits)
            .map_err(|_| IrError::Unsupported("object flags exceed format field width".into()))
    };
    Ok(match format {
        BinaryFormat::Elf => FileFlags::Elf {
            os_abi: 0,
            abi_version: 0,
            e_flags: bits,
        },
        BinaryFormat::Coff => FileFlags::Coff {
            characteristics: narrow()?,
        },
        BinaryFormat::MachO => FileFlags::MachO { flags: bits },
        BinaryFormat::Xcoff => FileFlags::Xcoff { f_flags: narrow()? },
        _ => unreachable!("format was validated before resolving flags"),
    })
}

fn from_header(
    format: crate::rustc_object::BinaryFormat,
    arch: crate::rustc_object::Architecture,
    sub: Option<crate::rustc_object::SubArchitecture>,
    endian: crate::rustc_object::Endianness,
    flags: crate::rustc_object::FileFlags,
    build_version: Option<crate::rustc_object::write::MachOBuildVersion>,
) -> Result<TargetConfig, IrError> {
    // rustc_private 使用 sysroot 的 object，版本/类型身份不属于 Forge API。
    // 以标准对象头传输事实，避免 transmute、枚举数字或手工架构名字映射。
    // 此处不传递代码，也不将对象容器宽度冒充 IR 指针宽度。
    if !matches!(
        format,
        crate::rustc_object::BinaryFormat::Coff
            | crate::rustc_object::BinaryFormat::Elf
            | crate::rustc_object::BinaryFormat::MachO
            | crate::rustc_object::BinaryFormat::Xcoff
    ) {
        return Err(IrError::Unsupported(format!(
            "unsupported rustc object format: {format:?}"
        )));
    }
    let mut header = crate::rustc_object::write::Object::new(format, arch, endian);
    header.set_sub_architecture(sub);
    header.flags = flags;
    if let Some(version) = build_version {
        if format != crate::rustc_object::BinaryFormat::MachO {
            return Err(IrError::Unsupported(
                "Mach-O build version on a different object format".into(),
            ));
        }
        header.set_macho_build_version(version);
    }
    let bytes = header
        .write()
        .map_err(|e| IrError::Unsupported(e.to_string()))?;
    TargetConfig::from_object(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustc_object::{
        Architecture as RustcArch, BinaryFormat as RustcFormat, Endianness as RustcEndian,
    };
    use code_forge::forge_object::target::{Architecture, Endianness};

    #[test]
    fn declared_object_abi_survives_sysroot_boundary_and_rejects_soft_float() {
        let registry = forge_abi::builtin::registry().unwrap();
        for (isa, conv, source) in [
            ("riscv32", "ilp32d", RustcArch::Riscv32),
            ("riscv64", "lp64d", RustcArch::Riscv64),
        ] {
            let binding = registry.binding(isa, conv).unwrap();
            for (features, expected) in [
                (vec![], 4),
                (vec!["zca"], 5),
                (vec!["ztso"], 20),
                (vec!["zca", "ztso", "unrelated"], 21),
            ] {
                let flags = declared_flags(binding, RustcFormat::Elf, conv, features).unwrap();
                for endian in [RustcEndian::Little, RustcEndian::Big] {
                    let config =
                        from_header(RustcFormat::Elf, source, None, endian, flags, None).unwrap();
                    assert!(matches!(config.flags(),
                        code_forge::forge_object::target::FileFlags::Elf { e_flags, .. }
                        if e_flags.0 == expected));
                    assert_eq!(
                        TargetConfig::from_object(&config.to_object().unwrap()).unwrap(),
                        config
                    );
                }
            }
            for wrong in ["", "ilp32", "ilp32f", "lp64", "lp64f"] {
                assert!(declared_flags(binding, RustcFormat::Elf, wrong, []).is_err());
            }
            assert!(declared_flags(binding, RustcFormat::Coff, conv, []).is_err());
        }
    }

    #[test]
    fn external_object_flags_are_data_and_keep_narrow_address_models() {
        let binding = forge_abi::AbiBinding::from_toml(
            r#"
isa = "external16"
conv = "external-abi"
pools = {}
[object.elf]
target_abi = "custom"
flags = 2147483648
feature_flags = { extension = 512 }
"#,
        )
        .unwrap();
        binding.validate().unwrap();
        let flags = declared_flags(&binding, RustcFormat::Elf, "custom", ["extension"]).unwrap();
        let config = from_header(
            RustcFormat::Elf,
            RustcArch::Msp430,
            None,
            RustcEndian::Little,
            flags,
            None,
        )
        .unwrap();
        assert!(matches!(
            config.flags(),
            code_forge::forge_object::target::FileFlags::Elf { e_flags, .. }
            if e_flags.0 == 0x8000_0200
        ));
        let empty = forge_abi::AbiBinding::from_toml(
            "isa = 'external16'\nconv = 'external-abi'\npools = {}",
        )
        .unwrap();
        assert_eq!(
            declared_flags(&empty, RustcFormat::Elf, "", []).unwrap(),
            crate::rustc_object::FileFlags::None
        );
        assert!(declared_flags(&empty, RustcFormat::Elf, "custom", []).is_err());
    }

    #[test]
    fn sysroot_object_boundary_preserves_address_models_and_endian() {
        for (source, endian, expected, expected_endian) in [
            (
                RustcArch::Msp430,
                RustcEndian::Little,
                Architecture::Msp430,
                Endianness::Little,
            ),
            (
                RustcArch::I386,
                RustcEndian::Little,
                Architecture::I386,
                Endianness::Little,
            ),
            (
                RustcArch::X86_64_X32,
                RustcEndian::Little,
                Architecture::X86_64_X32,
                Endianness::Little,
            ),
            (
                RustcArch::Aarch64_Ilp32,
                RustcEndian::Little,
                Architecture::Aarch64_Ilp32,
                Endianness::Little,
            ),
            (
                RustcArch::PowerPc,
                RustcEndian::Big,
                Architecture::PowerPc,
                Endianness::Big,
            ),
        ] {
            let config = from_header(
                RustcFormat::Elf,
                source,
                None,
                endian,
                crate::rustc_object::FileFlags::None,
                None,
            )
            .unwrap();
            assert_eq!(config.architecture(), expected);
            assert_eq!(config.endianness(), expected_endian);
        }
        let config = from_header(
            RustcFormat::Coff,
            RustcArch::Aarch64,
            Some(crate::rustc_object::SubArchitecture::Arm64EC),
            RustcEndian::Little,
            crate::rustc_object::FileFlags::None,
            None,
        )
        .unwrap();
        assert_eq!(
            config.sub_architecture(),
            Some(code_forge::forge_object::target::SubArchitecture::Arm64EC)
        );
    }

    #[test]
    fn rustc_platform_versions_cross_object_versions_without_pointer_assumptions() {
        use rustc_target::spec::{Env, Os, apple::OSVersion};
        let version = OSVersion {
            major: 13,
            minor: 2,
            patch: 7,
        };
        for (os, env, expected) in [
            (Os::MacOs, Env::Unspecified, 1),
            (Os::IOs, Env::Unspecified, 2),
            (Os::IOs, Env::Sim, 7),
            (Os::IOs, Env::MacAbi, 6),
            (Os::TvOs, Env::Unspecified, 3),
            (Os::TvOs, Env::Sim, 8),
            (Os::WatchOs, Env::Unspecified, 4),
            (Os::WatchOs, Env::Sim, 9),
            (Os::VisionOs, Env::Unspecified, 11),
            (Os::VisionOs, Env::Sim, 12),
        ] {
            for arch in [RustcArch::I386, RustcArch::X86_64, RustcArch::Aarch64_Ilp32] {
                let build = macho::build_version(&os, &env, version).unwrap();
                let config = from_header(
                    RustcFormat::MachO,
                    arch,
                    None,
                    RustcEndian::Little,
                    crate::rustc_object::FileFlags::None,
                    Some(build),
                )
                .unwrap();
                let build = config.macho_attributes().unwrap().build_version.unwrap();
                assert_eq!(build.platform.0, expected);
                assert_eq!(build.minos.0, 0x000d_0207);
                assert_eq!(build.sdk.0, 0);
                let bytes = code_forge::forge_object::ObjectWriter::new(&config)
                    .unwrap()
                    .write_to_vec()
                    .unwrap();
                assert_eq!(TargetConfig::from_object(&bytes).unwrap(), config);
            }
        }
        assert!(macho::build_version(&Os::Linux, &Env::Gnu, version).is_err());
        assert!(macho::build_version(&Os::MacOs, &Env::Sim, version).is_err());
    }
}
