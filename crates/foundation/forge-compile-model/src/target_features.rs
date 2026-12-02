//! 请求目标的可用 CPU 扩展。名称由 ISA 定义，不能从宿主 CPU 或地址宽度猜测。
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetFeatures(BTreeSet<String>);

impl TargetFeatures {
    /// 空集表示只允许不声明额外扩展的基线指令。
    pub const fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// 接收已经解析完启用/禁用与隐含关系的正向特性集合。
    /// 稳定排序和去重使插件编码及并发请求不受收集顺序影响。
    pub fn from_names(names: impl IntoIterator<Item = impl Into<String>>) -> Result<Self, String> {
        let mut features = BTreeSet::new();
        for name in names {
            let name = name.into();
            if name.is_empty()
                || name.starts_with('-')
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
            {
                return Err(format!("invalid target feature name: {name:?}"));
            }
            features.insert(name);
        }
        Ok(Self(features))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }
    pub fn names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_are_explicit_and_do_not_leak_between_requests() {
        let baseline = crate::CompileOptions::off();
        let extended = baseline.clone().with_target_features(
            TargetFeatures::from_names(["custom32.atomic", "ext8", "custom32.atomic"]).unwrap(),
        );
        assert_eq!(baseline.target_features().names().len(), 0);
        assert_eq!(
            extended.target_features().names().collect::<Vec<_>>(),
            ["custom32.atomic", "ext8"]
        );
        for name in ["", "+lse", "-lse", "ext,other", "ext name", "扩展"] {
            assert!(TargetFeatures::from_names([name]).is_err(), "{name}");
        }
    }
}
