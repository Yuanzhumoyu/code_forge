//! 渠道与组件只从根工具链文件读取；安装后的 CLI 也携带构建时的同一配置。
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Configuration {
    toolchain: Toolchain,
}

#[derive(Deserialize, Serialize)]
struct Toolchain {
    channel: String,
    profile: String,
    components: Vec<String>,
}

fn configuration() -> anyhow::Result<Configuration> {
    toml::from_str(include_str!("../../../../rust-toolchain.toml"))
        .context("解析根 rust-toolchain.toml")
}

pub fn resolve(requested: Option<&str>) -> anyhow::Result<String> {
    let default = configuration()?;
    let channel = requested.unwrap_or(&default.toolchain.channel);
    let channel = channel.strip_prefix('+').unwrap_or(channel);
    if channel.is_empty() || channel.starts_with('-') || channel.chars().any(char::is_whitespace) {
        bail!("非法工具链渠道 {channel:?}");
    }
    Ok(format!("+{channel}"))
}

pub fn project_configuration(selected: &str) -> anyhow::Result<String> {
    let mut configuration = configuration()?;
    // init 必须保留实际选择的渠道；否则下一次裸 cargo 会与刚构建的 DLL 错配。
    configuration.toolchain.channel = resolve(Some(selected))?[1..].into();
    toml::to_string(&configuration).context("生成项目工具链配置")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_and_project_configuration_preserve_the_same_toolchain() {
        let pinned = configuration().unwrap();
        assert!(pinned.toolchain.channel.starts_with("nightly-"));
        for selected in [None, Some("+nightly-2026-08-20"), Some("custom-compiler")] {
            let chosen = resolve(selected).unwrap();
            let project: Configuration =
                toml::from_str(&project_configuration(&chosen).unwrap()).unwrap();
            assert_eq!(format!("+{}", project.toolchain.channel), chosen);
            assert_eq!(project.toolchain.components, pinned.toolchain.components);
            assert_eq!(project.toolchain.profile, pinned.toolchain.profile);
        }
        assert_eq!(
            resolve(None).unwrap(),
            format!("+{}", pinned.toolchain.channel)
        );
        for invalid in ["", "+", "--help", "stable beta"] {
            assert!(resolve(Some(invalid)).is_err(), "{invalid}");
        }
    }
}
