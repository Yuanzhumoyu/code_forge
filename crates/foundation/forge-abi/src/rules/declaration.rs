//! 源声明保留字段是否出现；展开后的 AbiRules 只含值，不携带继承状态。
use super::*;

/// 可选规则字段的显式覆盖。TOML 直接写值，或用 `{ clear = true }` 清除父值。
/// 外层 Option 的 None 才表示省略，因此清除与继承不会混淆。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionalRule<T> {
    Value(T),
    Clear,
}

impl<T: Serialize> Serialize for OptionalRule<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::Clear => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("clear", &true)?;
                map.end()
            }
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OptionalRule<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Clear {
            clear: bool,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input<T> {
            Value(T),
            Clear(Clear),
        }
        match Input::deserialize(deserializer)? {
            Input::Value(value) => Ok(Self::Value(value)),
            Input::Clear(Clear { clear: true }) => Ok(Self::Clear),
            Input::Clear(_) => Err(serde::de::Error::custom("clear 必须为 true")),
        }
    }
}

/// 未展开的调用约定声明。所有可继承字段都显式区分省略与赋值。
///
/// 覆盖单位是整个顶层字段：空表重置该字段，表内未写成员取自身默认值，
/// 不混入父表成员。name、revision、aliases、note 属于本声明，不参与继承。
/// 程序构造声明与 TOML 使用相同语义，无须维护隐藏的“字段已写”位图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AbiRulesDecl {
    pub name: String,
    /// 子约定必须自行声明版本，不能因继承部分规则而继承父约定的兼容承诺。
    pub revision: Option<forge_abi_model::AbiRevision>,
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub note: Option<String>,
    pub position: Option<PositionRule>,
    pub return_position: Option<OptionalRule<PositionRule>>,
    pub int_pool: Option<String>,
    pub float_pool: Option<String>,
    pub vector_pool: Option<OptionalRule<String>>,
    pub stack_align: Option<u32>,
    pub red_zone: Option<OptionalRule<u32>>,
    pub shadow_bytes: Option<u32>,
    pub stack: Option<StackRules>,
    pub classify: Option<Vec<ClassRule>>,
    pub ret_classify: Option<Vec<ClassRule>>,
    pub variadic_classify: Option<Vec<ClassRule>>,
    pub fallback: Option<ClassAction>,
    pub callee_saved: Option<CalleeSavedRules>,
    pub callee_pop: Option<CalleePop>,
    pub hidden: Option<HiddenRules>,
    pub extensions: Option<ExtensionRules>,
    pub variadic_stack_only: Option<bool>,
    pub tail_calls: Option<TailCallRules>,
}

impl AbiRulesDecl {
    pub fn from_toml(text: &str) -> Result<Self, AbiError> {
        toml::from_str(text).map_err(|e| AbiError::Parse(e.to_string()))
    }

    /// 展开到完整值后再检查字段间约束；父必须是声明指定的完整规则。
    /// 例如子规则的 shadow_bytes 是否整除槽宽，要按继承后的 stack 判断。
    pub fn resolve(self, parent: Option<&AbiRules>) -> Result<AbiRules, AbiError> {
        if self.parent.as_deref() != parent.map(|rule| rule.name.as_str()) {
            return Err(AbiError::BadRules {
                name: self.name,
                why: format!("parent {:?} 未提供匹配的已展开规则", self.parent),
            });
        }
        macro_rules! inherit {
            ($field:ident, $default:expr) => {
                self.$field
                    .or_else(|| parent.map(|rule| &rule.$field).cloned())
                    .unwrap_or_else($default)
            };
        }
        macro_rules! optional {
            ($field:ident) => {
                match self.$field {
                    Some(OptionalRule::Value(value)) => Some(value),
                    Some(OptionalRule::Clear) => None,
                    None => parent.and_then(|rule| rule.$field.as_ref()).cloned(),
                }
            };
        }
        let rules = AbiRules {
            name: self.name,
            revision: self.revision,
            aliases: self.aliases,
            note: self.note,
            position: inherit!(position, PositionRule::default),
            return_position: optional!(return_position),
            int_pool: inherit!(int_pool, pool_int),
            float_pool: inherit!(float_pool, pool_float),
            vector_pool: optional!(vector_pool),
            stack_align: inherit!(stack_align, sixteen),
            red_zone: optional!(red_zone),
            shadow_bytes: inherit!(shadow_bytes, u32::default),
            stack: inherit!(stack, StackRules::default),
            classify: inherit!(classify, Vec::new),
            ret_classify: inherit!(ret_classify, Vec::new),
            variadic_classify: inherit!(variadic_classify, Vec::new),
            fallback: inherit!(fallback, fallback_default),
            callee_saved: inherit!(callee_saved, CalleeSavedRules::default),
            callee_pop: inherit!(callee_pop, CalleePop::default),
            hidden: inherit!(hidden, HiddenRules::default),
            extensions: inherit!(extensions, ExtensionRules::default),
            variadic_stack_only: inherit!(variadic_stack_only, bool::default),
            tail_calls: inherit!(tail_calls, TailCallRules::default),
        };
        rules.validate()?;
        Ok(rules)
    }
}
