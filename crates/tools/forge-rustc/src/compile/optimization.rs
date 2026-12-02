//! rustc 优化等级在外部入口解析一次；不依赖 ISA 或 Debug 文本的拼写。
use code_forge::backend::CompileOptions;
use code_forge::optimize::OptimizationLevel;
use rustc_session::config::OptLevel;
use std::ffi::OsStr;

pub(super) fn parse(level: OptLevel, value: Option<&OsStr>) -> Result<CompileOptions, String> {
    let level = match value {
        None => match level {
            OptLevel::No => None,
            OptLevel::Less => Some(OptimizationLevel::O1),
            OptLevel::More | OptLevel::Size | OptLevel::SizeMin => Some(OptimizationLevel::O2),
            OptLevel::Aggressive => Some(OptimizationLevel::O3),
        },
        Some(value) => match value
            .to_str()
            .ok_or_else(|| "FORGE_OPT_LEVEL 必须是 UTF-8 文本".to_owned())?
        {
            "0" => None,
            "1" => Some(OptimizationLevel::O1),
            "2" => Some(OptimizationLevel::O2),
            "3" => Some(OptimizationLevel::O3),
            value => return Err(format!("FORGE_OPT_LEVEL 只接受 0/1/2/3，实际为 {value:?}")),
        },
    };
    Ok(level.map_or_else(CompileOptions::off, CompileOptions::speed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVELS: [(OptLevel, Option<OptimizationLevel>); 6] = [
        (OptLevel::No, None),
        (OptLevel::Less, Some(OptimizationLevel::O1)),
        (OptLevel::More, Some(OptimizationLevel::O2)),
        (OptLevel::Aggressive, Some(OptimizationLevel::O3)),
        (OptLevel::Size, Some(OptimizationLevel::O2)),
        (OptLevel::SizeMin, Some(OptimizationLevel::O2)),
    ];

    #[test]
    fn rustc_levels_have_an_exhaustive_mapping() {
        for (level, expected) in LEVELS {
            assert_eq!(
                parse(level, None).unwrap().opt_level(),
                expected,
                "{level:?}"
            );
        }
    }

    #[test]
    fn explicit_level_overrides_every_rustc_level() {
        for (level, _) in LEVELS {
            for (value, expected) in [
                ("0", None),
                ("1", Some(OptimizationLevel::O1)),
                ("2", Some(OptimizationLevel::O2)),
                ("3", Some(OptimizationLevel::O3)),
            ] {
                assert_eq!(
                    parse(level, Some(OsStr::new(value))).unwrap().opt_level(),
                    expected,
                    "{level:?}, FORGE_OPT_LEVEL={value}"
                );
            }
        }
    }

    #[test]
    fn invalid_levels_cannot_fall_back_to_rustc() {
        for (level, _) in LEVELS {
            for value in ["", "4", "s", "z", "O2", "auto", " 2", "2 ", "二"] {
                let error = parse(level, Some(OsStr::new(value))).unwrap_err();
                assert!(error.contains("FORGE_OPT_LEVEL") && error.contains("0/1/2/3"));
            }
        }
    }
}
