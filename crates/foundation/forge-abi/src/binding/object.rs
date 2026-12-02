//! 对象头的 ABI 身份来自绑定声明；引擎不解释架构、位宽或特性名称。
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::AbiError;

/// `[object.<format>]`：规范目标 ABI、基础标志与按已解析特性附加的位。
///
/// `target_abi` 是前端解析出的机器 ABI 名称，例如 ilp32d，不是语言调用约定 C。
/// 标志采用格式定义的整数，特性只能增加互不重叠的能力位，不能改写基础 ABI。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectAbi {
    pub target_abi: String,
    pub flags: u32,
    #[serde(default)]
    pub feature_flags: BTreeMap<String, u32>,
}

impl ObjectAbi {
    pub(super) fn validate(&self, format: &str) -> Result<(), String> {
        let maximum = match format {
            "elf" | "macho" => u32::MAX,
            "coff" | "xcoff" => u32::from(u16::MAX),
            _ => return Err(format!("未知对象格式 `{format}`")),
        };
        if self.target_abi.trim() != self.target_abi {
            return Err("target_abi 不能包含首尾空白".into());
        }
        let mut occupied = self.flags;
        if occupied > maximum {
            return Err("基础标志超出对象格式的字段宽度".into());
        }
        for (feature, bits) in &self.feature_flags {
            if feature.trim().is_empty() || feature.trim() != feature {
                return Err("特性名不能为空或包含首尾空白".into());
            }
            if *bits == 0 || *bits > maximum || occupied & bits != 0 {
                return Err(format!("特性 `{feature}` 的标志为空、越界或与已有位重叠"));
            }
            occupied |= bits;
        }
        Ok(())
    }

    /// 只消费前端已经解析的特性，不从 triple、宿主 CPU 或原始 +feature 文本猜测。
    pub fn resolve<'a>(
        &self,
        target_abi: &str,
        features: impl IntoIterator<Item = &'a str>,
    ) -> Result<u32, AbiError> {
        if self.target_abi != target_abi {
            return Err(AbiError::BadRules {
                name: "object ABI".into(),
                why: format!(
                    "目标 ABI `{target_abi}` 与对象声明 `{}` 不一致",
                    self.target_abi
                ),
            });
        }
        Ok(features.into_iter().fold(self.flags, |flags, feature| {
            flags | self.feature_flags.get(feature).copied().unwrap_or(0)
        }))
    }
}
