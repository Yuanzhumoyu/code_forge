//! rustc 已解析目标与 Forge 对象层的边界，不再二次解释 target triple。

use crate::prelude::{IrError, Session, TargetConfig};
mod macho;

pub(crate) fn for_session(
    sess: &Session,
    isa: &str,
    abi: &forge_abi::AbiRegistry,
) -> Result<TargetConfig, IrError> {
    let format = object_format(sess.target.binary_format)?;
    let (arch, sub) = object_architecture(&sess.target)?;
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

/// rustc 的二进制格式枚举到工作区 object 的显式映射；未知格式 fail-closed。
///
/// 不直接调用 `BinaryFormat::to_object()`：该方法的返回类型来自 rustc_target
/// 编译时的 object 实例，在 sysroot 含两份 object（rust-std 与 rustc-dev）时
/// 无法从外部命名，`extern crate object` 亦因同名歧义报 E0464。
fn object_format(
    format: rustc_target::spec::BinaryFormat,
) -> Result<crate::rustc_object::BinaryFormat, IrError> {
    use rustc_target::spec::BinaryFormat as RustcFormat;
    Ok(match format {
        RustcFormat::Elf => crate::rustc_object::BinaryFormat::Elf,
        RustcFormat::Coff => crate::rustc_object::BinaryFormat::Coff,
        RustcFormat::MachO => crate::rustc_object::BinaryFormat::MachO,
        RustcFormat::Xcoff => crate::rustc_object::BinaryFormat::Xcoff,
        RustcFormat::Wasm => crate::rustc_object::BinaryFormat::Wasm,
    })
}

/// rustc 目标架构（字符串 + 指针宽度）到 object 架构的显式映射。
///
/// 这份表只表达 rustc 已解析的目标事实如何进入对象格式，不回读 triple、
/// 不按 ISA 名称补默认 ABI；未列出的架构明确拒绝。子架构（arm64e 等）
/// 当前不声明：Forge 发布目标不包含这类目标，调用方不得假设其存在。
fn object_architecture(
    target: &rustc_target::spec::Target,
) -> Result<
    (
        crate::rustc_object::Architecture,
        Option<crate::rustc_object::SubArchitecture>,
    ),
    IrError,
> {
    use crate::rustc_object::Architecture as Arch;
    // `rustc_target::spec::Arch` 是枚举，`Debug` 小写名与 triple 前缀一致
    // （仓内 link_runtime 亦用同一投影）；宽度取 target 的 u16 指针位宽。
    let name = format!("{:?}", target.arch).to_lowercase();
    let arch = match (name.as_str(), target.pointer_width) {
        ("x86_64", 64) => Arch::X86_64,
        ("x86_64", 32) => Arch::X86_64_X32,
        ("aarch64" | "aarch64_be", 64) => Arch::Aarch64,
        ("aarch64", 32) => Arch::Aarch64_Ilp32,
        ("arm" | "armeb", _) => Arch::Arm,
        ("i386" | "i486" | "i586" | "i686" | "x86", _) => Arch::I386,
        ("riscv32", _) => Arch::Riscv32,
        ("riscv64", _) => Arch::Riscv64,
        ("powerpc", _) => Arch::PowerPc,
        ("powerpc64" | "powerpc64le", _) => Arch::PowerPc64,
        ("s390x", _) => Arch::S390x,
        ("loongarch64", _) => Arch::LoongArch64,
        ("wasm32", _) => Arch::Wasm32,
        ("wasm64", _) => Arch::Wasm64,
        _ => {
            return Err(IrError::Unsupported(format!(
                "object architecture for rustc target `{name}` is not declared"
            )));
        }
    };
    Ok((arch, None))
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
    // 工作区 object 0.41 的标志字段是各格式模块的 newtype，显式构造；
    // 位宽检查不变，越界仍是诊断而不是截断。
    Ok(match format {
        BinaryFormat::Elf => FileFlags::Elf {
            os_abi: crate::rustc_object::elf::OsAbi(0),
            abi_version: 0,
            e_flags: crate::rustc_object::elf::FileFlags(bits),
        },
        BinaryFormat::Coff => FileFlags::Coff {
            characteristics: crate::rustc_object::pe::FileFlags(narrow()?),
        },
        BinaryFormat::MachO => FileFlags::MachO {
            flags: crate::rustc_object::macho::FileFlags(bits),
        },
        BinaryFormat::Xcoff => FileFlags::Xcoff {
            f_flags: crate::rustc_object::xcoff::FileFlags(narrow()?),
        },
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
    // 对象编码用工作区 object 0.41（与 forge-object-model 同一实例），
    // 再由模型的 from_object 解析标准头部建立 TargetConfig；两端的枚举
    // 在 object_target.rs 顶部显式映射，不 transmute、不按数字猜类型。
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
