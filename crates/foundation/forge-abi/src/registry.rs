//! 约定注册表 + 宿主钩子。
//!
//! **约定是使用者的数据**：注册表把 `约定名 → AbiRules`、`(ISA, 约定名) → AbiBinding`
//! 与可选的宿主钩子放在一起；引擎不经注册表就不认任何约定名（未注册 ⇒ 明确报错，
//! 绝不静默退回 `Default`——旧设计里 IR 的 `CallConv::Default` 就是这么变成死值的）。

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::binding::AbiBinding;
use crate::engine::{AbiTarget, ClassDir, Signature, plan_fn};
use crate::error::AbiError;
use crate::plan::AbiPlan;
use crate::rules::{AbiRules, ClassAction};
use crate::ty::TyView;

mod snapshot;

/// 仅支持星号的完整匹配；不把目标三元组拆成固定位置的架构／系统枚举。
fn target_matches(pattern: &str, target: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == target;
    };
    let Some(mut remaining) = target.strip_prefix(head) else {
        return false;
    };
    let mut pieces = rest.split('*').peekable();
    while let Some(piece) = pieces.next() {
        if pieces.peek().is_none() {
            return remaining.ends_with(piece);
        }
        let Some(offset) = remaining.find(piece) else {
            return false;
        };
        remaining = &remaining[offset + piece.len()..];
    }
    unreachable!("split always yields at least one piece")
}

/// 宿主钩子：数据表达不了的**语言专属**约定（Swift `self`/`error`、Go context/GC、
/// 自定义分类…）。默认实现什么都不做——引擎只用数据也能工作。
/// 钩子在注册表快照间共享；实现必须保证相同输入的规划结果稳定，不能读取可变环境配置。
pub trait AbiHooks: Send + Sync {
    /// 覆盖分类（返回 `Some` 即接管；`None` = 继续用规则表）。
    ///
    /// `dir` 是分类方向：同一个类型在**参数位**与**返回位**的落点可以不同
    /// （AAPCS64 的 >16B 聚合：参数 byval、返回 x8 sret），钩子必须能区分。
    /// 声明属性来自同一输入签名；返回动作即承担这些声明的物理语义，包括 inreg。
    /// 普通副本地址另以默认声明分类，不继承被指对象的属性。
    fn classify(
        &self,
        _rules: &AbiRules,
        _ty: &TyView,
        _dir: ClassDir,
        _attrs: &crate::DeclAttrs,
    ) -> Option<ClassAction> {
        None
    }

    /// plan 出锅后的最后调整（例如按语言规则加上下文寄存器、改 callee-saved）。
    fn adjust_plan(&self, _plan: &mut AbiPlan) {}
}

/// 约定注册表。
#[derive(Clone, Default)]
pub struct AbiRegistry {
    rules: BTreeMap<String, AbiRules>,
    bindings: BTreeMap<(String, String), AbiBinding>,
    hooks: BTreeMap<String, Arc<dyn AbiHooks>>,
    // 请求环境只影响抽象名解析；规则、绑定与钩子仍保持原始身份。
    // 不复制或改名 c 的规则，否则显式约定和钩子的语义会随选择次序改变。
    target: Option<(String, String)>,
}

/// 已校验的 ABI 数据扩展；独占借用使校验和提交之间不能插入其他修改。
///
/// 候选状态只克隆规则与绑定，不复制或调用宿主钩子。取消时只丢弃候选；
/// 发布时替换两张数据表，原有钩子保留原对象和所有权。
#[must_use = "丢弃扩展会取消注册，只有 publish 会提交"]
pub struct AbiExtension<'a> {
    registry: &'a mut AbiRegistry,
    rules: BTreeMap<String, AbiRules>,
    bindings: BTreeMap<(String, String), AbiBinding>,
}

impl AbiExtension<'_> {
    /// 提交完整候选状态；此阶段不再解析、校验或调用扩展代码。
    pub fn publish(self) {
        self.registry.rules = self.rules;
        self.registry.bindings = self.bindings;
    }
}

impl std::fmt::Debug for AbiRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbiRegistry")
            .field("rules", &self.rules.keys().collect::<Vec<_>>())
            .field(
                "bindings",
                &self
                    .bindings
                    .keys()
                    .map(|(isa, conv)| format!("{isa}/{conv}"))
                    .collect::<Vec<_>>(),
            )
            .field("hooks", &self.hooks.keys().collect::<Vec<_>>())
            .field("target", &self.target)
            .finish()
    }
}

impl AbiRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 派生指定目标／前端的解析快照。None 明确表示调用方未提供目标环境，
    /// 此时才使用 ISA 内的唯一别名；显式但未声明的环境不能回退到该别名。
    /// 目标字符串是开放数据，不在此处解释架构、系统、指针宽度或端序。
    pub fn with_target(mut self, target: Option<String>, frontend: &str) -> Self {
        self.target = target.map(|target| (target, frontend.to_owned()));
        self
    }

    /// 当前快照的解析作用域：`(目标三元组, 前端名)`；`None` 表示未声明目标。
    ///
    /// **跨请求缓存必须把它纳入键**：同一份规则在不同目标下解析出的物理约定
    /// 不同（例如 `c` 在 windows-msvc 上是 `win64`、在 linux-gnu 上是 `sysv64`），
    /// 只按约定名 + 签名缓存会把一套目标的 plan 复用到另一套目标上。
    pub fn target_scope(&self) -> Option<(&str, &str)> {
        self.target
            .as_ref()
            .map(|(target, frontend)| (target.as_str(), frontend.as_str()))
    }

    /// 按已选 ISA、完整目标及前端规范名解析绑定，不沿用通用 IR 别名或默认 C。
    ///
    /// 同 ISA 可同时注册多套系统 ABI。零匹配或多匹配均拒绝，声明顺序、模式
    /// 长短与约定名字都不提供隐式优先级。选择成功只说明映射存在；载体能力仍
    /// 由前端投影与后端 planner 验证。
    pub fn resolve_frontend(
        &self,
        isa: &str,
        target: &str,
        frontend: &str,
        abi: &str,
    ) -> Result<String, AbiError> {
        let candidates: Vec<_> = self
            .bindings
            .values()
            .filter(|binding| {
                binding.isa == isa
                    && binding.frontend.iter().any(|mapping| {
                        mapping.frontend == frontend
                            && mapping.abi == abi
                            && mapping
                                .targets
                                .iter()
                                .any(|pattern| target_matches(pattern, target))
                    })
            })
            .map(|binding| binding.conv.as_str())
            .collect();
        match candidates.as_slice() {
            [conv] => Ok((*conv).to_owned()),
            _ => Err(AbiError::BadRules {
                name: format!("{isa}/{frontend}/{abi}@{target}"),
                why: if candidates.is_empty() {
                    "未声明此前端 ABI 的目标绑定".into()
                } else {
                    format!("前端 ABI 的目标绑定有歧义：{}", candidates.join(", "))
                },
            }),
        }
    }

    /// 为插件准备规则与绑定的原子扩展；空文本表示该类数据没有新增项。
    ///
    /// 插件可以重复声明完全相同的数据，但不能改变既有约定或绑定。先在
    /// 候选表展开继承、检查依赖及冲突，再验证别名唯一性和各格式重定位表
    /// 的一致性；任一步失败都不改变当前注册表。
    pub fn prepare_extension(
        &mut self,
        rules: &str,
        binding: &str,
    ) -> Result<AbiExtension<'_>, AbiError> {
        let mut candidate = Self {
            rules: self.rules.clone(),
            bindings: self.bindings.clone(),
            hooks: BTreeMap::new(),
            // 扩展校验针对目录本身，不受某个编译请求的目标选择影响。
            target: None,
        };
        if !rules.trim().is_empty() {
            candidate.insert_rules_toml(rules)?;
        }
        if !binding.trim().is_empty() {
            candidate.insert_binding_toml(binding)?;
        }
        for (name, original) in &self.rules {
            if candidate.rules.get(name) != Some(original) {
                return Err(AbiError::BadRules {
                    name: name.clone(),
                    why: "插件不能覆盖已注册的约定".into(),
                });
            }
        }
        for (key, original) in &self.bindings {
            if candidate.bindings.get(key) != Some(original) {
                return Err(AbiError::BadRules {
                    name: format!("{}/{}", key.0, key.1),
                    why: "插件不能覆盖已注册的 ABI 绑定".into(),
                });
            }
        }
        let isas: std::collections::BTreeSet<_> = candidate
            .bindings
            .keys()
            .map(|(isa, _)| isa.as_str())
            .collect();
        let aliases: std::collections::BTreeSet<_> = candidate
            .rules
            .values()
            .flat_map(|r| r.aliases.iter().map(String::as_str))
            .collect();
        for isa in isas {
            for alias in &aliases {
                candidate.resolve_conv(isa, alias)?;
            }
            candidate.link_tables(isa)?;
        }
        Ok(AbiExtension {
            registry: self,
            rules: candidate.rules,
            bindings: candidate.bindings,
        })
    }

    /// 只装内置约定（`c`/`win64`/`sysv64`/`aapcs64`/`lp64d`）。
    pub fn with_builtin_rules() -> Result<Self, AbiError> {
        let mut r = Self::new();
        for rule in crate::builtin::rules()? {
            r.insert_rules(rule)?;
        }
        Ok(r)
    }

    /// 注册完整规则。程序对字段的修改按值保留，不再推断是否省略。
    pub fn insert_rules(&mut self, rules: AbiRules) -> Result<(), AbiError> {
        rules.validate()?;
        self.rules.insert(rules.name.clone(), rules);
        Ok(())
    }

    /// 展开源声明后原子注册；父约定必须已注册，失败不会替换既有规则。
    pub fn insert_rules_decl(&mut self, declaration: crate::AbiRulesDecl) -> Result<(), AbiError> {
        let parent = declaration
            .parent
            .as_ref()
            .and_then(|name| self.rules.get(name));
        let rules = declaration.resolve(parent)?;
        self.rules.insert(rules.name.clone(), rules);
        Ok(())
    }

    /// 从 TOML 文本加一份约定。
    pub fn insert_rules_toml(&mut self, text: &str) -> Result<(), AbiError> {
        self.insert_rules_decl(crate::AbiRulesDecl::from_toml(text)?)
    }

    /// 加一份 (ISA, 约定) 绑定。
    pub fn insert_binding(&mut self, binding: AbiBinding) -> Result<(), AbiError> {
        binding.validate()?;
        if !self.rules.contains_key(&binding.conv) {
            return Err(AbiError::BadRules {
                name: binding.isa.clone(),
                why: format!(
                    "绑定指向未注册的约定 `{}`（先 `insert_rules`）",
                    binding.conv
                ),
            });
        }
        self.bindings
            .insert((binding.isa.clone(), binding.conv.clone()), binding);
        Ok(())
    }

    /// 从 TOML 文本加一份绑定。
    pub fn insert_binding_toml(&mut self, text: &str) -> Result<(), AbiError> {
        self.insert_binding(AbiBinding::from_toml(text)?)
    }

    /// 某 ISA 的**链接层重定位表**（目标约定数据，v27 M6-98）：合并该 ISA 所有
    /// 绑定的 `[link.<format>]`。同一 `(format, 语义名)` 在多个约定里必须一致
    /// （不一致 ⇒ 报错：链接类型不能"按约定"自相矛盾）。
    pub fn link_table(
        &self,
        isa: &str,
        format: forge_abi_model::LinkFormat,
    ) -> Result<forge_abi_model::LinkRelocTable, AbiError> {
        Ok(forge_abi_model::LinkRelocTable::new(
            self.link_tables(isa)?
                .entries()
                .iter()
                .filter(|entry| entry.format == format)
                .cloned()
                .collect(),
        ))
    }

    /// 捕获该 ISA 的全部对象格式契约，随编译结果交付；消费者不重新读取目录。
    /// 按实际绑定数据遍历格式，不能在编译层维护另一份格式列表。
    pub fn link_tables(&self, isa: &str) -> Result<forge_abi_model::LinkRelocTable, AbiError> {
        let mut merged: std::collections::BTreeMap<_, forge_abi_model::LinkReloc> =
            Default::default();
        for ((bisa, conv), binding) in &self.bindings {
            if bisa != isa {
                continue;
            }
            for (format_name, entries) in &binding.link {
                let format = forge_abi_model::LinkFormat::parse(format_name).ok_or_else(|| {
                    AbiError::BadRules {
                        name: format!("{isa}/{conv}"),
                        why: format!("unknown object format {format_name}"),
                    }
                })?;
                for (name, e) in entries {
                    let ent = forge_abi_model::LinkReloc {
                        format,
                        name: name.clone(),
                        encoding: e.clone(),
                    };
                    let key = (format, name.clone());
                    if let Some(prev) = merged.get(&key) {
                        if prev != &ent {
                            return Err(AbiError::BadRules {
                                name: format!("{isa}/{conv}"),
                                why: format!(
                                    "`[link.{}] {name}` 与同 ISA 其它约定的声明冲突\
                                 （{:?} vs {:?}）",
                                    format.as_str(),
                                    prev.encoding,
                                    e
                                ),
                            });
                        }
                    } else {
                        merged.insert(key, ent);
                    }
                }
            }
        }
        let table = forge_abi_model::LinkRelocTable::new(merged.into_values().collect());
        table.validate().map_err(|error| AbiError::BadRules {
            name: isa.into(),
            why: error.to_string(),
        })?;
        Ok(table)
    }

    /// 挂宿主钩子（按约定名）。
    pub fn insert_hooks(&mut self, conv: &str, hooks: Arc<dyn AbiHooks>) {
        self.hooks.insert(conv.to_string(), hooks);
    }

    pub fn rules(&self, name: &str) -> Option<&AbiRules> {
        self.rules.get(name)
    }

    /// 名称准入不要求为抽象 ABI 另造一份空规则。实际 ISA 与目标范围在
    /// resolve_conv 中检查；这里只供 IR 名称层确认该名称已有声明。
    pub fn declares_convention(&self, name: &str) -> bool {
        self.rules.contains_key(name)
            || self.target.as_ref().is_some_and(|(_, frontend)| {
                self.bindings.values().any(|binding| {
                    binding
                        .frontend
                        .iter()
                        .any(|mapping| mapping.frontend == *frontend && mapping.abi == name)
                })
            })
    }

    /// 取一份绑定（**精确 `(isa, conv)`**；别名解析见 [`AbiRegistry::resolve_conv`]）。
    pub fn binding(&self, isa: &str, conv: &str) -> Option<&AbiBinding> {
        self.bindings.get(&(isa.to_string(), conv.to_string()))
    }

    /// 把请求的约定名解析成**这台机器上实际生效的那一份**（规则 + 绑定同源）。
    ///
    /// ```text
    /// 显式 (isa, conv) 绑定存在        ⇒ 就用它（宿主的覆写入口）
    /// 否则，显式目标下的抽象名称      ⇒ 只查此前端的目标映射（必须唯一匹配）
    /// 否则找"声称代答 conv 且在这台机器上有绑定"的约定
    ///   恰好一份                     ⇒ 用它（内置：x86 的 c→win64、riscv 的 c→lp64d…）
    ///   多于一份                     ⇒ 报错（不按注册序猜）
    ///   一份都没有                   ⇒ 原样返回 conv（后续报"缺注册/缺绑定"，消息照旧）
    /// ```
    ///
    /// **为什么必须整套换**：`c` 自己那份规则是"通用 C 家族兜底"（by_class、无 shadow、
    /// 返回走 `int` 池）——拿它去配 Windows 的寄存器池会得到 by_class 的槽位与 RCX 返回，
    /// 与真实 C ABI 不符（实测：混合 int/float 参数读错、sret+by-ref 槽位错位）。
    pub fn resolve_conv(&self, isa: &str, conv: &str) -> Result<String, AbiError> {
        if self.binding(isa, conv).is_some() {
            return Ok(conv.to_string());
        }
        if let Some((target, frontend)) = &self.target {
            let mapped = self.bindings.values().any(|binding| {
                binding.isa == isa
                    && binding
                        .frontend
                        .iter()
                        .any(|mapping| mapping.frontend == *frontend && mapping.abi == conv)
            });
            // 前端映射是抽象名称的定义；有映射但目标不匹配时必须报错。
            // 没有映射的精确物理约定仍可显式使用，例如跨系统调用约定。
            if mapped
                || self
                    .rules
                    .values()
                    .any(|rule| rule.aliases.iter().any(|alias| alias == conv))
            {
                return self.resolve_frontend(isa, target, frontend, conv);
            }
        }
        let candidates: Vec<&str> = self
            .rules
            .values()
            .filter(|r| r.aliases.iter().any(|a| a == conv) && self.binding(isa, &r.name).is_some())
            .map(|r| r.name.as_str())
            .collect();
        match candidates.len() {
            0 => Ok(conv.to_string()),
            1 => Ok(candidates[0].to_string()),
            _ => Err(AbiError::BadRules {
                name: format!("{isa}/{conv}"),
                why: format!(
                    "约定 `{conv}` 在这台机器上有多份候选（都声称代答且有绑定）：{}——\
                     别名必须唯一；要覆写就注册自己的 `{conv}` 规则 + `(isa, \"{conv}\")` 绑定",
                    candidates.join(", ")
                ),
            }),
        }
    }

    /// 已注册的约定名（排序）。
    pub fn conv_names(&self) -> Vec<&str> {
        self.rules.keys().map(String::as_str).collect()
    }

    /// 已注册的 (ISA, 约定) 对。
    pub fn binding_names(&self) -> Vec<(String, String)> {
        self.bindings
            .keys()
            .map(|(isa, conv)| (isa.clone(), conv.clone()))
            .collect()
    }

    /// **算一个签名的调用计划**（引擎入口的唯一推荐入口）。
    pub fn plan(
        &self,
        target: &dyn AbiTarget,
        conv: &str,
        sig: &Signature,
    ) -> Result<AbiPlan, AbiError> {
        let isa = target.isa_name();
        let requested = conv;
        // 别名解析：`c` 这类抽象名落到这台机器上**整套**生效的约定（规则 + 绑定同源）。
        let conv: &str = &self.resolve_conv(isa, requested)?;
        let rules = self.rules.get(conv).ok_or_else(|| AbiError::BadRules {
            name: conv.to_string(),
            why: format!(
                "约定 `{conv}` 未注册（已注册：{}）——约定必须由使用者提供（内置见 forge_abi::builtin）",
                if self.rules.is_empty() {
                    "（空）".to_string()
                } else {
                    self.conv_names().join(", ")
                }
            ),
        })?;
        let binding = self.binding(isa, conv).ok_or_else(|| AbiError::BadRules {
            name: format!("{isa}/{conv}"),
            why: format!(
                "ISA `{isa}` 没有为约定 `{conv}` 注册寄存器绑定（AbiBinding）——\
                     规则是平台无关的，寄存器由绑定给出（已注册：{:?}）",
                self.binding_names()
            ),
        })?;
        // 钩子按**生效名**挂；别名解析前的名字也算（`insert_hooks("c", …)` 在解析成
        // `win64` 之后仍要生效，否则"挂上却永远不触发"）。
        let hooks = self
            .hooks
            .get(conv)
            .or_else(|| self.hooks.get(requested))
            .map(|b| &**b);
        let mut plan = plan_fn(target, rules, binding, sig, hooks)?;
        // 保存分类产生的对象映射。寄存器本身不足以重建 SSE 分组或字段偏移。
        let expected_args: Vec<_> = plan.args.iter().map(|arg| arg.parts.clone()).collect();
        let expected_copies: Vec<_> = plan.args.iter().map(|arg| arg.copies.clone()).collect();
        let expected_rets = plan.ret_parts.clone();
        if let Some(h) = self.hooks.get(conv).or_else(|| self.hooks.get(requested)) {
            h.adjust_plan(&mut plan);
            // 钩子可以调整物理计划，但不能把请求伪装成另一约定或修订。
            // 同步版本是规则作者的责任，不允许事后抹去版本检查。
            if plan.conv != rules.name || plan.revision != rules.revision {
                return Err(AbiError::BadRules {
                    name: rules.name.clone(),
                    why: "ABI hook changed convention identity or revision".into(),
                });
            }
            // 重排后再次检查目标范围、相对偏移对齐及区域边界；无钩子时复用引擎检查。
            crate::stack::validate(&plan, sig, target, rules)?;
            crate::pointers::validate(target, &plan, sig, rules)?;
            crate::variadic::finish(target, rules, binding, sig, &mut plan)?;
        }
        crate::clobbers::validate(&plan, &target.register_topology())?;
        crate::copies::validate(target, rules, binding, sig, &plan)?;
        for arg in &plan.args {
            let index = arg
                .index
                .filter(|i| *i < expected_args.len())
                .ok_or_else(|| AbiError::Unsupported {
                    conv: conv.into(),
                    what: "参数计划缺少原始类型索引".into(),
                })?;
            // 附加物理输入与主落点同属调用契约，钩子不能删除或改到另一寄存器。
            if arg.copies != expected_copies[index] {
                return Err(AbiError::Unsupported {
                    conv: conv.into(),
                    what: "钩子改变了 ABI 参数副本".into(),
                });
            }
            crate::carriers::validate_parts(
                target,
                conv,
                &expected_args[index],
                &arg.parts,
                &arg.place.reg_refs().collect::<Vec<_>>(),
            )?;
            if arg.parts.is_empty() && arg.place.indirect_ptr().is_none() {
                crate::carriers::validate_scalar(
                    conv,
                    &sig.params[index].1,
                    &arg.place.reg_refs().collect::<Vec<_>>(),
                )?;
            }
        }
        if plan.ret_parts.len() != sig.rets.len() {
            return Err(AbiError::Unsupported {
                conv: conv.into(),
                what: "返回片段表与原始签名不一致".into(),
            });
        }
        let ret_parts: Vec<_> = plan.ret_parts.iter().flatten().copied().collect();
        // 标量与聚合混合的多值返回仍每值一槽；只验证对应聚合槽。
        let regs: Vec<_> = plan.ret.reg_refs().collect();
        if sig.rets.len() == 1 {
            crate::carriers::validate_parts(target, conv, &expected_rets[0], &ret_parts, &regs)?;
            if ret_parts.is_empty() {
                crate::carriers::validate_scalar(conv, &sig.rets[0], &regs)?;
            }
        } else {
            for (i, parts) in plan.ret_parts.iter().enumerate() {
                crate::carriers::validate_parts(
                    target,
                    conv,
                    &expected_rets[i],
                    parts,
                    regs.get(i).map(std::slice::from_ref).unwrap_or(&[]),
                )?;
                if parts.is_empty() {
                    crate::carriers::validate_scalar(
                        conv,
                        &sig.rets[i],
                        regs.get(i).map(std::slice::from_ref).unwrap_or(&[]),
                    )?;
                }
            }
        }
        Ok(plan)
    }
}
