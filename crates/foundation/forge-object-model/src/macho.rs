//! Mach-O 头和平台命令属于对象目标，不由指针宽度或后端名称推导。
use forge_ir::IrError;
use object::read::macho::{MachHeader, MachOFile};

/// LC_BUILD_VERSION 的可交付字段；版本使用 Mach-O 的 16.8.8 编码。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachOBuildVersion {
    pub platform: object::macho::Platform,
    pub minos: object::macho::Version,
    pub sdk: object::macho::Version,
}

/// 完整 CPU subtype 包含能力位，不能只保留通用 SubArchitecture 投影。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachOAttributes {
    pub cpu_subtype: object::macho::CpuSubtype,
    pub build_version: Option<MachOBuildVersion>,
}

impl MachOAttributes {
    pub(super) fn apply(self, object: &mut object::write::Object<'_>) {
        object.set_macho_cpu_subtype(self.cpu_subtype);
        if let Some(build) = self.build_version {
            let mut version = object::write::MachOBuildVersion::default();
            version.platform = build.platform;
            version.minos = build.minos;
            version.sdk = build.sdk;
            object.set_macho_build_version(version);
        }
    }
}

pub(super) fn read(file: &object::File<'_>) -> Result<Option<MachOAttributes>, IrError> {
    match file {
        object::File::MachO32(file) => read_macho(file).map(Some),
        object::File::MachO64(file) => read_macho(file).map(Some),
        _ => Ok(None),
    }
}

fn read_macho<M: MachHeader>(file: &MachOFile<'_, M>) -> Result<MachOAttributes, IrError> {
    let endian = file.endian();
    let mut commands = file.macho_load_commands().map_err(error)?;
    let mut build_version = None;
    // 通用读取器只返回首条命令；这里遍历全部，以免隐藏重复平台或损坏的尾部。
    while let Some(command) = commands.next().map_err(error)? {
        if matches!(
            command.cmd(),
            object::macho::LC_VERSION_MIN_MACOSX
                | object::macho::LC_VERSION_MIN_IPHONEOS
                | object::macho::LC_VERSION_MIN_TVOS
                | object::macho::LC_VERSION_MIN_WATCHOS
        ) {
            return Err(error(
                "legacy Mach-O minimum-version commands are not supported",
            ));
        }
        if let Some((build, tools)) = command.build_version(endian).map_err(error)? {
            // 当前 object writer 不能保留工具版本数组，不能静默删掉输入事实。
            if !tools.is_empty() || build_version.is_some() {
                return Err(error(
                    "unsupported tool versions or duplicate Mach-O build version",
                ));
            }
            build_version = Some(MachOBuildVersion {
                platform: build.platform.get(endian),
                minos: build.minos.get(endian),
                sdk: build.sdk.get(endian),
            });
        }
    }
    Ok(MachOAttributes {
        cpu_subtype: file.macho_header().cpusubtype(endian),
        build_version,
    })
}

fn error(error: impl std::fmt::Display) -> IrError {
    IrError::Unsupported(format!("Mach-O target attributes: {error}"))
}
