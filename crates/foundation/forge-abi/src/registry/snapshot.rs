//! 可传输的完整 ABI 数据快照。请求替换接收方目录，不与接收方内置规则合并。
//! Rust 钩子包含代码与所有权，不能作为 TOML 数据静默丢弃或按同名重建。
use super::AbiRegistry;
use crate::rules::VaListDecl;
use crate::{AbiBinding, AbiError, AbiRules};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    rules: Vec<AbiRules>,
    bindings: Vec<AbiBinding>,
}

/// 快照包含完整规则语义；字段含义或默认行为改变时必须升级，禁止旧格式回退。
/// v2 在发送端展开 va_list 预置，接收端不再按自己的内置名字解释请求。
/// v3 移除完整规则中的 parent，并统一空 tail_calls 与省略表的默认值。
/// v4 增加字段模式与资源条件；接收端必须执行相同的条件分类语义。
/// v5 统一线性变参的传递表示与对齐，移除聚合专属间接字段及 scalar_align。
/// v6 传递每份约定的精确 revision，未版本化不与任意修订匹配。
/// v7 用显式逻辑位段替代 u32 清零掩码；原生条目必须声明 clear_bits。
/// v8 增加同质聚合取参策略，保留成员上限、间接阈值及独立游标／对齐语义。
/// v9 按声明区分 InReg 分类，禁止沿用普通规则后重试整数池的旧语义。
/// v10 将隐藏结果输入及回送组成声明感知的有序规则，删除旧固定槽字段。
/// v11 显式区分固定预留与源参数分配，携带整指针耗尽、栈或固定落点策略。
/// v12 携带对象 ABI 身份及特性标志；旧接收方不能静默丢弃这些链接契约。
/// v13 携带符号锚定的原生重定位；旧接收方不能把LO记录错误地指向最终数据符号。
/// v14 显式传输命名栈槽单位，调用方与定义方必须在同一字节位置开始变参。
/// v15 显式传输连续参数区的同质对象内联策略，不能由接收方按大小猜测。
/// v16 声明同质向量成员的对象宽度和保存槽中的字节位置，防止大端接收方读错槽端。
/// v17 分别声明标量在常规槽和溢出槽内的位置，不能用同质聚合的成员规则替代。
/// v18 独立声明命名标量的栈内位置，不能让旧接收方按槽首读取。
/// v19 的发送方和接收方按同一声明分配未命名栈载体；不能与 v18 的槽首语义混用。
/// v20 的聚合尺寸谓词同时用于传参、返回和线性取参。
/// v21 单独声明间接对象副本的对齐下限。
const VERSION: u32 = 21;

fn freeze_rules(rules: &AbiRules) -> Result<AbiRules, AbiError> {
    let mut frozen = rules.clone();
    if let Some(declaration) = &rules.hidden.va_list {
        let shape = declaration.resolve().ok_or_else(|| AbiError::BadRules {
            name: rules.name.clone(),
            why: format!(
                "ABI snapshot cannot resolve va_list preset {:?}",
                declaration.preset_name()
            ),
        })?;
        // 名字只是源规则的速记，完整字段／保存区／取参策略才是可传输的契约。
        // 显式形状也复制，确保导出不会修改调用方正在使用的注册表。
        frozen.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape.clone())));
    }
    Ok(frozen)
}

impl AbiRegistry {
    /// 导出已展开继承及预置形状的规则与完整绑定，按键排序以获得确定性字节。
    /// 目标作用域来自请求自己的模块，不作为第二份目标信息传输。
    /// 包含任何 Rust 钩子的目录均拒绝；调用方不能在传输中失去行为。
    pub fn encode_snapshot(&self) -> Result<String, AbiError> {
        if !self.hooks.is_empty() {
            return Err(AbiError::Unsupported {
                conv: self.hooks.keys().cloned().collect::<Vec<_>>().join(", "),
                what: "ABI snapshot cannot transfer Rust hooks".into(),
            });
        }
        let snapshot = Snapshot {
            version: VERSION,
            rules: self
                .rules
                .values()
                .map(freeze_rules)
                .collect::<Result<_, _>>()?,
            bindings: self.bindings.values().cloned().collect(),
        };
        toml::to_string(&snapshot).map_err(|e| AbiError::Parse(e.to_string()))
    }

    /// 从完整快照建立独立目录。空目录保持为空，不补入插件或宿主的内置约定。
    /// 先拒绝旧版本、重复键、未展开继承／预置及非法绑定，全部成功才返回可用目录。
    pub fn decode_snapshot(text: &str) -> Result<Self, AbiError> {
        let snapshot: Snapshot =
            toml::from_str(text).map_err(|e| AbiError::Parse(e.to_string()))?;
        let bad = |why: &str| AbiError::BadRules {
            name: "ABI snapshot".into(),
            why: why.into(),
        };
        if snapshot.version != VERSION {
            return Err(bad("unsupported ABI snapshot version"));
        }
        let mut registry = Self::new();
        for rules in snapshot.rules {
            // AbiRules 不含 parent，serde 已在构造完整规则前拒绝未展开的声明。
            if matches!(rules.hidden.va_list, Some(VaListDecl::Preset(_))) {
                return Err(bad("snapshot rules must have expanded va_list presets"));
            }
            if registry.rules.contains_key(&rules.name) {
                return Err(bad("duplicate rules in ABI snapshot"));
            }
            registry.insert_rules(rules)?;
        }
        for binding in snapshot.bindings {
            if registry.binding(&binding.isa, &binding.conv).is_some() {
                return Err(bad("duplicate binding in ABI snapshot"));
            }
            registry.insert_binding(binding)?;
        }
        Ok(registry)
    }
}
