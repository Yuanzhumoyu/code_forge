//! ISA 注册清单（v28 M2）：新 ISA 只加 TOML + 一条 manifest，不改 Rust。
//!
//! `isa/manifest.toml` 是**发行后端清单**：每个 `[[isa]]` 描述一份谱、它的模块名、
//! 可选部件、它服务的 rustc 目标三元组前缀，以及是否注入 alloc shim。
//!
//! `forge-codegen/build.rs` 读它，做两件事：
//!
//! 1. 为每条调 [`forge_isa_dsl::gen_file::pregenerate`] 预生成 `$OUT_DIR` 落盘件；
//! 2. 生成 `arch_registry.rs`（模块 include + 原子注册入口 + `ensure_all`）与
//!    `host_abi.rs`（后端自带的独立宿主 ABI 参照工厂）。
//!
//! 这样新增 ISA 只需要改数据，不再动 `arch/*.rs`、编译器适配器或 `compile.rs`。

use crate::gen_file::MacroArgs;
use crate::{ExpandOptions, Parts};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// `isa/manifest.toml` 的根。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub isa: Vec<ManifestEntry>,
}

/// 单条发行后端。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestEntry {
    /// 后端发现名称；实际 ISA 来自谱的 `[meta].name`，两者不要求相等。
    pub name: String,
    /// Rust 模块名（`arch::<module>::<module>`）。
    pub module: String,
    /// 谱路径，相对 workspace 根（`isa/x86.toml`）。
    pub spec: String,
    /// 可选部件名（`encode`/`decode`/`asm`/`tm`）；省略 = 全开。
    #[serde(default)]
    pub parts: Option<Vec<String>>,
    /// rustc 目标三元组**前缀**（`x86_64`、`aarch64`…）。
    #[serde(default)]
    pub targets: Vec<String>,
    /// 是否允许 rustc 后端注入 alloc/mem shim（Windows x64 运行时）。
    #[serde(default)]
    pub alloc_shim: bool,
    /// 本后端可充当宿主 C ABI 参照的平台条件。与后端一起声明，核心不维护白名单。
    #[serde(default)]
    pub host_abi: Vec<HostAbiEntry>,
    /// 可选运行时实现文件，相对 workspace 根。文件提供 `symbols()` 工厂；
    /// 模块与目标机一起生成，不需要手写另一张后端模块或符号目录。
    #[serde(default)]
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostAbiEntry {
    /// Rust cfg 条件（不含外层 cfg(...)），由构建目标求值。
    pub when: String,
    pub convention: String,
    /// 可选 CPU 探测实现文件，路径相对 workspace 根；提供 detect() -> TargetFeatures。
    /// 与 ABI 的 cfg 条件一起编译，缺省仅承认基线，不从编译选项复制可用扩展。
    #[serde(default)]
    pub features: Option<String>,
    /// 若为 true，`features` 模块同时导出 `wide_vector_limit() -> u16` 供宿主宽向量档位裁剪。
    #[serde(default)]
    pub wide_vector_limit: bool,
    /// 可选环境策略文件，提供 environment() -> HostEnvironment。缺省采用运行库的
    /// 精确编译目标；自定义别名或平台规则由后端声明，不能放入公共 ISA 白名单。
    #[serde(default)]
    pub environment: Option<String>,
    /// 宿主参照专用的规则/绑定文件，路径相对 workspace 根，按声明顺序加载。
    /// 可复用内置约定，也可为新增后端提供全新约定，不修改内置 ABI 名单。
    #[serde(default)]
    pub rules: Vec<String>,
    #[serde(default)]
    pub bindings: Vec<String>,
}

impl ManifestEntry {
    /// 构造 `isa_from_file!` 的等价参数（build script 预生成与生成物宏必须同源）。
    pub fn macro_args(&self) -> Result<MacroArgs, String> {
        if self.name.trim().is_empty() {
            return Err("[[isa]].name 不能为空".into());
        }
        if self.module.trim().is_empty() {
            return Err(format!("[[isa.{}]].module 不能为空", self.name));
        }
        if self.spec.trim().is_empty() {
            return Err(format!("[[isa.{}]].spec 不能为空", self.name));
        }
        let mut opts = ExpandOptions::new();
        opts.name = Some(self.module.clone());
        if !self.host_abi.is_empty() {
            opts.host_abi = Some(format!("crate::arch::{}_host_abi", self.module));
            opts.default_abi_target =
                Some(format!("crate::arch::{}_default_abi_target", self.module));
        }
        if let Some(source) = &self.runtime {
            if !self.has_tm() || source.trim().is_empty() {
                return Err(format!(
                    "[[isa.{}]].runtime requires tm and a source path",
                    self.name
                ));
            }
            opts.runtime_symbols = Some(format!("crate::arch::{}::runtime::symbols", self.module));
        }
        if let Some(parts) = &self.parts {
            opts.parts = Parts::from_names(parts)
                .map_err(|e| format!("[[isa.{}]].parts: {e}", self.name))?;
        }
        Ok(MacroArgs {
            path: self.spec.clone(),
            opts,
        })
    }

    /// 是否生成 TargetMachine 集成层（`parts` 省略 = 全开）。
    pub fn has_tm(&self) -> bool {
        self.parts
            .as_ref()
            .is_none_or(|p| p.iter().any(|x| x == "tm"))
    }

    /// alloc shim 的架构键（rustc `Arch` 的 Debug 小写）；目前只有 x86_64。
    pub fn alloc_shim_arch(&self) -> String {
        match self.targets.first().map(String::as_str) {
            Some("amd64") => "x86_64".to_string(),
            Some(t) => t.to_string(),
            None => self.name.clone(),
        }
    }

    /// `parts` 的 TOML 数组文本（写进生成物；省略 = 不写）。
    pub fn parts_toml(&self) -> Option<String> {
        self.parts.as_ref().map(|p| {
            let items: Vec<String> = p.iter().map(|x| format!("\"{x}\"")).collect();
            format!(", parts = [{}]", items.join(", "))
        })
    }
}

/// 生成 `arch_registry.rs` 的文本（build.rs 落盘；测试可直接断言）。
pub fn render_arch_registry(m: &Manifest) -> String {
    let mut s = String::from(
        "// 由 build.rs 从 isa/manifest.toml 生成（v28 M2）——请勿手工编辑。\n\
         // 新增 ISA 只改 isa/manifest.toml。\n\n",
    );
    for e in &m.isa {
        let parts = e.parts_toml().unwrap_or_default();
        let (runtime_module, runtime_factory) = match &e.runtime {
            Some(source) => (
                format!(
                    "    pub(crate) mod runtime {{ include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../../\", {source:?})); }}\n"
                ),
                format!(
                    ", runtime_symbols = {:?}",
                    format!("crate::arch::{}::runtime::symbols", e.module)
                ),
            ),
            None => (String::new(), String::new()),
        };
        let host = if e.host_abi.is_empty() {
            String::new()
        } else {
            format!(
                ", host_abi = {:?}, default_abi_target = {:?}",
                format!("crate::arch::{}_host_abi", e.module),
                format!("crate::arch::{}_default_abi_target", e.module)
            )
        };
        // 只有发行宿主生成注册入口；DSL 机器本身不认识编译层。一次发布的是
        // 持有真实机器的编译器及目标前缀，不再另行注册按名字下转型的管线工厂。
        let registration = if e.has_tm() {
            // 空前缀表同样合法；逐项构造 String，避免 [].map(String::from)
            // 无法推导空数组元素类型，限制不声明 rustc 目标的外部发行后端。
            let targets = e
                .targets
                .iter()
                .map(|target| format!("String::from({target:?})"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "    pub fn ensure_registered() {{\n        static INIT: std::sync::OnceLock<()> = std::sync::OnceLock::new();\n        INIT.get_or_init(|| {{\n            let compiler = crate::MachineCompiler::new(TargetMachine::new_arc()).with_name({name:?});\n            crate::Registry::global().register_backend(std::sync::Arc::new(compiler), &[{targets}]).expect(\"发行后端注册冲突\");\n        }});\n    }}\n",
                name = e.name,
            )
        } else {
            String::new()
        };
        s.push_str(&format!(
            "#[allow(clippy::module_inception)]\npub mod {m} {{\n{runtime_module}    forge_dsl::isa_from_file!(\"{spec}\", name = \"{m}\"{parts}{host}{runtime_factory});\n    pub use self::{m}::*;\n{registration}}}\n",
            m = e.module,
            spec = e.spec,
            parts = parts
        ));
    }
    // 目标只随可编译的后端发布；不再生成优先于动态目录的第二条查询路径。
    s.push_str("/// 注册全部发行后端的 ISA 数据（Registry；幂等）。\n");
    s.push_str("pub fn ensure_all() {\n");
    for e in m.isa.iter().filter(|e| e.has_tm()) {
        s.push_str(&format!("    {}::ensure_registered();\n", e.module));
    }
    s.push_str("}\n\n");
    s.push_str(
        "/// 该架构是否有 alloc/mem shim（Windows x64 运行时）。\n\
         pub fn has_alloc_shim(arch: &str) -> bool {\n",
    );
    let shims: Vec<String> = m
        .isa
        .iter()
        .filter(|e| e.alloc_shim)
        .map(|e| format!("\"{}\"", e.alloc_shim_arch()))
        .collect();
    s.push_str(&format!("    [{}].contains(&arch)\n}}\n", shims.join(", ")));
    s
}

/// 生成发行后端的宿主 ABI 参照；没有名字到管线工厂的注册表。
pub fn render_host_abi(m: &Manifest) -> String {
    let mut s = String::from(
        "// 由 build.rs 从 isa/manifest.toml 生成（v28 M2）——请勿手工编辑。\n\
         // 宿主 ABI 参照由机器实例返回，planner 随请求创建。\n\n",
    );
    let tm_entries: Vec<&ManifestEntry> = m.isa.iter().filter(|e| e.has_tm()).collect();
    for e in &tm_entries {
        if e.host_abi.is_empty() {
            continue;
        }
        // 使用同一平台声明选择默认解析环境，不创建宿主 planner 或授予执行能力。
        // 未匹配平台的交叉后端保留无环境语义；核心不解释任何 ISA／系统名字。
        let platforms = e
            .host_abi
            .iter()
            .map(|host| host.when.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        s.push_str(&format!(
            "\npub(crate) fn {module}_default_abi_target() -> Option<forge_ir::TargetTriple> {{\n    #[cfg(any({platforms}))]\n    {{ Some(forge_isa_runtime::machine::host::HostEnvironment::native_target()) }}\n    #[cfg(not(any({platforms})))]\n    {{ None }}\n}}\n",
            module = e.module,
        ));
        // 参照按后端惰性创建，机器构造本身不调用工厂，避免 planner 持有的
        // 独立机器在初始化时递归索取参照。没有按名字分派的第二份目录。
        s.push_str(&format!("\npub(crate) fn {}_host_abi() -> Option<std::sync::Arc<forge_isa_runtime::machine::host::HostAbi>> {{\n    static REFERENCE: std::sync::OnceLock<Option<std::sync::Arc<forge_isa_runtime::machine::host::HostAbi>>> = std::sync::OnceLock::new();\n    REFERENCE.get_or_init(|| {{\n        #[allow(unused_mut)]\n        let mut reference = None;\n", e.module));
        for host in &e.host_abi {
            let mut extensions = String::new();
            let environment = match &host.environment {
                Some(path) => format!(
                    "        mod host_environment {{ include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../../\", {path:?})); }}\n        let environment = host_environment::environment();\n"
                ),
                None => "        let environment = forge_isa_runtime::machine::host::HostEnvironment::native();\n".into(),
            };
            let feature_probe = match &host.features {
                Some(path) => format!(
                    "        mod host_features {{ include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../../\", {path:?})); }}\n        let features = host_features::detect();\n"
                ),
                None => "        let features = forge_isa_runtime::TargetFeatures::new();\n".into(),
            };
            for (method, paths) in [
                ("insert_rules_toml", &host.rules),
                ("insert_binding_toml", &host.bindings),
            ] {
                for path in paths {
                    extensions.push_str(&format!(
                        "        abi.{method}(include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../../\", {path:?}))).expect(\"valid host ABI data\");\n"
                    ));
                }
            }
            let wide_vector_hook = if host.wide_vector_limit {
                ".with_wide_vector_limit(host_features::wide_vector_limit)"
            } else {
                ""
            };
            s.push_str(&format!(
                "    #[cfg({when})]\n    {{\n        assert!(reference.is_none(), \"overlapping host ABI declarations\");\n        let machine = std::sync::Arc::new(crate::arch::{module}::TargetMachine::new());\n        let isa = crate::TargetMachine::isa_info(machine.as_ref()).name().to_owned();\n        #[allow(unused_mut)]\n        let mut abi = forge_abi::builtin::registry().expect(\"valid built-in host ABI\");\n{extensions}        let planner = crate::pipeline::abi_target::call_planner(machine, std::sync::Arc::new(abi));\n{feature_probe}{environment}        reference = Some(std::sync::Arc::new(forge_isa_runtime::machine::host::HostAbi::new(isa, {conv:?}, planner, features, environment){wide_vector_hook}));\n    }}\n",
                when = host.when, module = e.module, conv = host.convention, wide_vector_hook = wide_vector_hook
            ));
        }
        s.push_str("        reference\n    }).clone()\n}\n");
    }
    // 清单驱动的当前宿主默认机器别名与工厂：完全由 manifest 的 host_abi cfg 生成，不写死任何 ISA 名。
    for e in &tm_entries {
        if e.host_abi.is_empty() {
            continue;
        }
        let platforms = e
            .host_abi
            .iter()
            .map(|host| host.when.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        s.push_str(&format!(
            "\n#[cfg(any({platforms}))]\npub type HostTargetMachine = crate::arch::{module}::TargetMachine;\n\
             #[cfg(any({platforms}))]\npub fn host_target_machine() -> HostTargetMachine {{\n    crate::arch::{module}::TargetMachine::new()\n}}\n\
             #[cfg(all(feature = \"jit\", any({platforms})))]\nimpl crate::runtime::jit::JitLoader<HostTargetMachine> {{\n\
             \x20   /// 为当前编译宿主创建默认 `JitLoader`（自动使用 `isa/manifest.toml` 声明的宿主后端与宿主 ABI）。\n\
             \x20   pub fn host() -> Self {{\n\
             \x20       Self::new(host_target_machine())\n\
             \x20   }}\n\
             \x20   /// 使用自定义编译选项为当前编译宿主创建 `JitLoader`。\n\
             \x20   pub fn host_with_options(options: crate::CompileOptions) -> Self {{\n\
             \x20       Self::from_context(std::sync::Arc::new(crate::CompileContext::new(\n\
             \x20           std::sync::Arc::new(host_target_machine()),\n\
             \x20           options,\n\
             \x20       )))\n\
             \x20   }}\n\
             }}\n",
            module = e.module,
        ));
    }
    let all_platforms: Vec<&str> = tm_entries
        .iter()
        .flat_map(|e| e.host_abi.iter().map(|h| h.when.as_str()))
        .collect();
    if !all_platforms.is_empty() {
        let joined = all_platforms.join(", ");
        s.push_str(&format!(
            "\n/// 当前编译宿主是否在 `isa/manifest.toml` 中声明了原生发行后端。\n\
             pub const HAS_HOST_TARGET: bool = cfg!(any({joined}));\n",
        ));
    }
    s
}

/// 生成测试用的静态后端遍历。清单新增目标机后，公共契约自动纳入验证；
/// 不按宿主筛掉交叉后端，也不为测试建立第二张 ISA 名单或生产工厂表。
pub fn render_machine_contracts(m: &Manifest) -> String {
    let mut source = String::from(
        "// 发行清单生成的测试遍历；调用方自行核对机器提供的宿主执行能力。\n\
         macro_rules! machine_catalog {\n    ($visit:ident) => {\n        [\n",
    );
    for entry in m.isa.iter().filter(|entry| entry.has_tm()) {
        source.push_str(&format!(
            "            $visit!({name:?}, forge_codegen::arch::{module}::TargetMachine::new),\n",
            name = entry.name,
            module = entry.module,
        ));
    }
    source.push_str("        ]\n    };\n}\n");
    source
}

/// 读并校验清单；路径错误、未知键、重复名/模块/目标都报错。
pub fn load(path: &Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读 manifest {} 失败：{e}", path.display()))?;
    let m: Manifest =
        toml::from_str(&text).map_err(|e| format!("manifest {} TOML 错误：{e}", path.display()))?;
    validate(&m)?;
    Ok(m)
}

/// 结构校验（与 `deny_unknown_fields` 互补的语义检查）。
pub fn validate(m: &Manifest) -> Result<(), String> {
    if m.isa.is_empty() {
        return Err("manifest 里没有任何 [[isa]]".into());
    }
    let mut names = std::collections::BTreeSet::new();
    let mut modules = std::collections::BTreeSet::new();
    let mut targets = std::collections::BTreeSet::new();
    for e in &m.isa {
        if !names.insert(e.name.clone()) {
            return Err(format!("manifest 重复的 ISA 名 `{}`", e.name));
        }
        if !modules.insert(e.module.clone()) {
            return Err(format!("manifest 重复的模块名 `{}`", e.module));
        }
        // 构造一次参数，顺带校验 spec/parts。
        e.macro_args()?;
        for host in &e.host_abi {
            if !e.has_tm() || host.convention.trim().is_empty() {
                return Err(format!(
                    "[[isa.{}]].host_abi requires tm and a convention",
                    e.name
                ));
            }
            let predicate = syn::parse_str::<syn::Meta>(&host.when)
                .map_err(|error| format!("[[isa.{}]].host_abi invalid cfg: {error}", e.name))?;
            validate_cfg(&predicate)?;
            if host
                .environment
                .as_ref()
                .is_some_and(|path| path.trim().is_empty())
            {
                return Err(format!(
                    "[[isa.{}]].host_abi has an empty environment policy path",
                    e.name
                ));
            }
            if host
                .features
                .as_ref()
                .is_some_and(|path| path.trim().is_empty())
            {
                return Err(format!(
                    "[[isa.{}]].host_abi has an empty feature probe path",
                    e.name
                ));
            }
            if host.wide_vector_limit && host.features.is_none() {
                return Err(format!(
                    "[[isa.{}]].host_abi sets wide_vector_limit without features probe",
                    e.name
                ));
            }
            if host
                .rules
                .iter()
                .chain(&host.bindings)
                .any(|path| path.trim().is_empty())
            {
                return Err(format!(
                    "[[isa.{}]].host_abi has an empty data path",
                    e.name
                ));
            }
        }
        for t in &e.targets {
            if t.trim().is_empty() {
                return Err(format!("[[isa.{}]].targets 里有空串", e.name));
            }
            if !targets.insert(t.clone()) {
                return Err(format!("manifest 目标前缀 `{t}` 被多条 ISA 声明"));
            }
        }
    }
    Ok(())
}

/// 校验 cfg 的结构而不枚举 target_arch/target_os 的取值；新目标仍由 rustc 求值。
fn validate_cfg(meta: &syn::Meta) -> Result<(), String> {
    match meta {
        syn::Meta::Path(path) if path.get_ident().is_some() => Ok(()),
        syn::Meta::NameValue(value)
            if value.path.get_ident().is_some()
                && matches!(&value.value, syn::Expr::Lit(lit) if matches!(lit.lit, syn::Lit::Str(_))) =>
        {
            Ok(())
        }
        syn::Meta::List(list)
            if list.path.is_ident("all")
                || list.path.is_ident("any")
                || list.path.is_ident("not") =>
        {
            let args = list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .map_err(|error| format!("host_abi invalid cfg: {error}"))?;
            if list.path.is_ident("not") && args.len() != 1 {
                return Err("host_abi cfg not(...) requires one predicate".into());
            }
            args.iter().try_for_each(validate_cfg)
        }
        _ => Err("host_abi invalid cfg predicate".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Manifest {
        Manifest {
            isa: vec![
                ManifestEntry {
                    name: "a".into(),
                    module: "a".into(),
                    spec: "isa/a.toml".into(),
                    parts: None,
                    targets: vec!["a64".into()],
                    alloc_shim: false,
                    host_abi: vec![],
                    runtime: None,
                },
                ManifestEntry {
                    name: "b".into(),
                    module: "b".into(),
                    spec: "isa/b.toml".into(),
                    parts: Some(vec!["encode".into(), "asm".into()]),
                    targets: vec!["b64".into()],
                    alloc_shim: true,
                    host_abi: vec![],
                    runtime: None,
                },
            ],
        }
    }

    #[test]
    fn manifest_roundtrip_and_options() {
        let m = sample();
        let text = toml::to_string(&m).expect("serialize");
        let back: Manifest = toml::from_str(&text).expect("parse");
        validate(&back).expect("valid");
        assert_eq!(back.isa[1].parts.as_ref().unwrap().len(), 2);
        let args = back.isa[1].macro_args().unwrap();
        assert_eq!(args.opts.name.as_deref(), Some("b"));
        assert!(args.opts.parts.encode && args.opts.parts.asm && !args.opts.parts.tm);
    }

    #[test]
    fn duplicate_names_and_targets_are_rejected() {
        let mut m = sample();
        m.isa[1].name = "a".into();
        assert!(validate(&m).unwrap_err().contains("重复的 ISA 名"));
        let mut m = sample();
        m.isa[1].targets = vec!["a64".into()];
        assert!(validate(&m).unwrap_err().contains("目标前缀"));
    }

    #[test]
    fn bad_parts_are_rejected() {
        let mut m = sample();
        m.isa[0].parts = Some(vec!["vm".into()]);
        assert!(validate(&m).unwrap_err().contains("未知部件"));
    }

    /// M2 的核心：新增一条 manifest 条目就出现在生成注册表里，不需要改 Rust。
    #[test]
    fn registry_renders_any_manifest_entry() {
        let mut m = sample();
        m.isa.push(ManifestEntry {
            name: "vendor_c".into(),
            module: "c".into(),
            spec: "isa/c.toml".into(),
            parts: None,
            targets: vec!["c32".into()],
            alloc_shim: true,
            runtime: Some("isa/custom32-runtime.rs".into()),
            host_abi: vec![HostAbiEntry {
                when: "target_pointer_width = \"32\"".into(),
                convention: "custom32".into(),
                features: Some("isa/custom32-features.rs".into()),
                wide_vector_limit: false,
                environment: Some("isa/custom32-environment.rs".into()),
                rules: vec!["isa/custom32-rules.toml".into()],
                bindings: vec!["isa/custom32-binding.toml".into()],
            }],
        });
        let reg = render_arch_registry(&m);
        assert!(reg.contains("pub mod c {"));
        assert!(reg.contains(".with_name(\"vendor_c\")"));
        assert!(reg.contains("isa/custom32-runtime.rs"));
        assert!(reg.contains("runtime_symbols = \"crate::arch::c::runtime::symbols\""));
        assert_eq!(
            m.isa[2]
                .macro_args()
                .unwrap()
                .opts
                .runtime_symbols
                .as_deref(),
            Some("crate::arch::c::runtime::symbols")
        );
        assert!(reg.contains("host_abi = \"crate::arch::c_host_abi\""));
        assert!(reg.contains("default_abi_target = \"crate::arch::c_default_abi_target\""));
        assert_eq!(
            m.isa[2]
                .macro_args()
                .unwrap()
                .opts
                .default_abi_target
                .as_deref(),
            Some("crate::arch::c_default_abi_target")
        );
        assert_eq!(
            m.isa[2].macro_args().unwrap().opts.host_abi.as_deref(),
            Some("crate::arch::c_host_abi")
        );
        assert!(reg.contains("&[String::from(\"c32\")]"));
        assert!(!reg.contains("isa_for_target"));
        assert!(!reg.contains("pub const TARGETS"));
        assert!(reg.contains("    c::ensure_registered();"));
        assert!(reg.contains("has_alloc_shim"));
        assert!(reg.contains("\"c32\""));
        assert!(reg.contains("MachineCompiler::new(TargetMachine::new_arc())"));
        assert!(reg.contains("register_backend(std::sync::Arc::new(compiler)"));
        syn::parse_file(&reg).expect("generated compiler catalog is valid Rust");
        let hooks = render_host_abi(&m);
        assert!(!hooks.contains("register_pipeline"));
        assert!(hooks.contains("HostAbi::new(isa, \"custom32\", planner, features, environment)"));
        assert!(hooks.contains("TargetMachine::isa_info(machine.as_ref()).name()"));
        assert!(hooks.contains("isa/custom32-features.rs"));
        assert!(hooks.contains("let features = host_features::detect()"));
        assert!(hooks.contains("isa/custom32-environment.rs"));
        assert!(hooks.contains("let environment = host_environment::environment()"));
        assert!(hooks.contains("fn c_host_abi()"));
        assert!(hooks.contains("fn c_default_abi_target()"));
        assert!(!hooks.contains("HostAbiRegistry"));
        assert!(hooks.contains("#[cfg(target_pointer_width = \"32\")]"));
        assert!(hooks.contains("abi.insert_rules_toml(include_str!"));
        assert!(hooks.contains("abi.insert_binding_toml(include_str!"));
        assert!(hooks.contains("isa/custom32-binding.toml"));
        validate(&m).unwrap();
        syn::parse_file(&hooks).expect("generated registration is valid Rust");
        let contracts = render_machine_contracts(&m);
        assert!(
            contracts.contains("$visit!(\"vendor_c\", forge_codegen::arch::c::TargetMachine::new)")
        );
        assert!(
            !contracts.contains("forge_codegen::arch::b::"),
            "没有目标机的谱不构造机器"
        );
        assert!(!contracts.contains("#[cfg"), "交叉模型不能因宿主条件漏验");
        syn::parse_file(&contracts).expect("generated contract traversal is valid Rust");
    }

    #[test]
    fn host_abi_requires_a_machine_and_valid_cfg() {
        let host = HostAbiEntry {
            when: "all(target_arch = \"custom32\", target_pointer_width = \"32\")".into(),
            convention: "custom-c".into(),
            features: None,
            wide_vector_limit: false,
            environment: None,
            rules: vec![],
            bindings: vec![],
        };
        let mut m = sample();
        m.isa[0].host_abi = vec![host.clone()];
        validate(&m).unwrap();
        m.isa[0].host_abi[0].features = Some(" ".into());
        assert!(
            validate(&m)
                .unwrap_err()
                .contains("empty feature probe path")
        );
        m.isa[0].host_abi[0].features = None;
        m.isa[0].host_abi[0].environment = Some(" ".into());
        assert!(
            validate(&m)
                .unwrap_err()
                .contains("empty environment policy path")
        );
        m.isa[0].host_abi[0].environment = None;
        for invalid in [
            "all(",
            "not()",
            "not(unix, windows)",
            "unknown(unix)",
            "target_arch = 32",
        ] {
            m.isa[0].host_abi[0].when = invalid.into();
            assert!(validate(&m).is_err(), "{invalid}");
        }
        m.isa[0].host_abi.clear();
        m.isa[1].host_abi = vec![host];
        assert!(validate(&m).unwrap_err().contains("requires tm"));
    }

    #[test]
    fn runtime_requires_a_machine_and_source() {
        let mut m = sample();
        m.isa[0].runtime = Some("".into());
        assert!(
            validate(&m)
                .unwrap_err()
                .contains("runtime requires tm and a source path")
        );
        m.isa[0].runtime = None;
        m.isa[1].runtime = Some("isa/b-runtime.rs".into());
        assert!(
            validate(&m)
                .unwrap_err()
                .contains("runtime requires tm and a source path")
        );
    }

    /// 仓库里真实的 manifest：每条谱都能按 manifest 参数预生成（数据驱动接入的实证）。
    #[test]
    fn shipped_manifest_entries_pregenerate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let m = load(&root.join("isa/manifest.toml")).expect("load shipped manifest");
        let out = root.join("target/tmp/manifest_pregenerate");
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).expect("temp out");
        for e in &m.isa {
            let args = e.macro_args().expect("macro args");
            crate::gen_file::pregenerate(&args, &out)
                .unwrap_or_else(|err| panic!("pregenerate {}: {err}", e.name));
        }
        let n = std::fs::read_dir(&out).unwrap().count();
        assert!(n >= m.isa.len(), "每条 manifest 都应落盘一份生成物");
    }
}
