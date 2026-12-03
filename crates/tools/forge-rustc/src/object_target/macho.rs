//! rustc 目标平台映射到 Mach-O 命令；只解释 OS／环境，不选择 ISA 实现。
use crate::prelude::IrError;
use rustc_target::spec::{Env, Os, apple::OSVersion};

pub(super) fn build_version(
    os: &Os,
    env: &Env,
    version: OSVersion,
) -> Result<crate::rustc_object::write::MachOBuildVersion, IrError> {
    use crate::rustc_object::macho;
    // 平台号是对象格式契约，不能把模拟器、Mac Catalyst 与设备合并。
    // 未知组合报错，不按宿主或目标名字的前缀猜测默认平台。
    let platform = match (os, env) {
        (Os::MacOs, Env::Unspecified) => macho::PLATFORM_MACOS,
        (Os::IOs, Env::Unspecified) => macho::PLATFORM_IOS,
        (Os::IOs, Env::Sim) => macho::PLATFORM_IOSSIMULATOR,
        (Os::IOs, Env::MacAbi) => macho::PLATFORM_MACCATALYST,
        (Os::TvOs, Env::Unspecified) => macho::PLATFORM_TVOS,
        (Os::TvOs, Env::Sim) => macho::PLATFORM_TVOSSIMULATOR,
        (Os::WatchOs, Env::Unspecified) => macho::PLATFORM_WATCHOS,
        (Os::WatchOs, Env::Sim) => macho::PLATFORM_WATCHOSSIMULATOR,
        (Os::VisionOs, Env::Unspecified) => macho::PLATFORM_XROS,
        (Os::VisionOs, Env::Sim) => macho::PLATFORM_XROSSIMULATOR,
        _ => {
            return Err(IrError::Unsupported(format!(
                "unsupported Mach-O platform: {os:?}/{env:?}"
            )));
        }
    };
    let mut build = crate::rustc_object::write::MachOBuildVersion::default();
    build.platform = platform;
    // 工作区 object 0.41 用 newtype 版本值；编码仍是 16.8.8 位域。
    build.minos = macho::Version::new(version.major, version.minor, version.patch);
    // 机器码生成未使用 SDK；最终系统链接器设置产物 SDK 版本，不能捏造本机版本。
    build.sdk = macho::Version::new(0, 0, 0);
    Ok(build)
}
