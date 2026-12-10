//! 生成物**落盘**与**宿主预生成**（v18 S10d）。
//!
//! ## 为什么生成物要落文件
//!
//! 整份生成物（x86 全部件 1.0 MB token、arm64 0.5 MB）以前是 `isa_from_file!` 的
//! **宏展开结果**。rust-analyzer 的展开管线对它报一批假阳性
//! `expected expression` / `expected R_PAREN`（定宽/混合字长 ISA 上必现；`rustc`/
//! `clippy`/全门禁完全无关——证据见 `docs/guides/rust-analyzer-notes.md`）。
//! 换成"生成物写进 `$OUT_DIR` 的文件 + 展开只留 `include!`"后，RA 走的是**文件**这条
//! 常规路径：同一份 token 文本，RA 自己的解析器对它是零 `ERROR` 节点。
//!
//! ## 为什么由 build script 生成，而不是宏自己写
//!
//! 两条实测约束（2026-09-23）：
//!
//! 1. **RA 只在分析开始前登记一次可加载文件**。它自己会跑 build script（本仓
//!    `forge-ir` 的 `opcode_gen.rs` 就是这么被正常加载的），但看不见分析开始后才由
//!    proc 宏写出来的文件——实测那个文件明明存在、mtime 早于诊断，RA 仍报
//!    `macro-error: failed to load file …`，随后生成模块的项在 20+ 个文件里全变
//!    "unresolved import"，比原来的假阳性更糟。所以生成物必须**在 build script 阶段**
//!    就位：宿主在 build.rs 里调 [`pregenerate_host`]。
//! 2. **`TokenStream::to_string()` 是**上下文相关**的**：同样的 token 流，proc 宏里
//!    （rustc 的美化打印，带换行缩进）与普通二进制里（proc-macro2 的紧凑打印）产出的
//!    文本不同。若宏侧与 build script 侧都写文件，两侧会**互相覆盖**（x86 2.6 MB vs
//!    1.3 MB），每次构建都多一轮重编。因此**只允许一个写者**：文件一律由 build script
//!    写（内容是确定的紧凑打印），宏侧只发 `include!`；文件缺失就 fail-closed 报出
//!    可操作的错误（见 [`expand_file_emitted`]）。
//!
//! ## 文件名为什么是"参数哈希"而不是"内容哈希"
//!
//! `include!` 的路径必须**稳定**：RA（以及任何缓存了展开结果的东西）会记住上一次的
//! 路径。内容哈希会让"改了 TOML"变成"换了一个文件名"，旧路径永远不再生成 ⇒ 报
//! "文件不存在"。参数哈希（TOML 路径 + `spec_tests`/`name`/`parts`）同时保证
//! 两件事：① 同一调用点的路径跨内容变更**恒定**；② 同一份谱的不同变体（`spec_tests`
//! 真假、部件不同、宿主不同）落到**不同**文件，互不覆盖。
//!
//! ## 与 cargo 的交互（为什么不重编死循环）
//!
//! build script 只在 cargo 判定它"脏"时才跑（`cargo:rerun-if-changed` 覆盖谱的**全部**
//! 来源文件、显式声明的源文件或目录、以及生成器自身）。Cargo 会把 build script 的
//! 失效传播给整个宿主包，所以应把 ISA 声明放在独立文件中，不跟踪普通测试逻辑。
//! 生成内容相同时保留文件和时间戳；改变时才原子替换，不制造额外的文件失效。

use crate::{ExpandOptions, Parts};

/// `isa_from_file!` 的完整参数（路径 + 展开选项）——宏侧与 build script 侧共用同一份解析。
#[derive(Debug, Clone)]
pub struct MacroArgs {
    /// 谱路径**原样**（相对路径按 [`crate::read_isa_file`] 的候选顺序解析）。
    pub path: String,
    /// 展开选项。
    pub opts: ExpandOptions,
}

/// 解析 `isa_from_file!` 的参数：
/// `"path.toml"[, spec_tests = <bool>][, name = "…"][, parts = ["encode", …]]`。
///
/// 宏（`forge-dsl`）与 build script 预生成都走这里，**参数语义只有一处**。
/// 返回 `syn::Error` 是为了让宏侧能用 `to_compile_error()` 保住出错 token 的 span。
pub fn parse_macro_args(tokens: proc_macro2::TokenStream) -> syn::Result<MacroArgs> {
    RawArgs::parse_checked(syn::parse2::<RawArgs>(tokens)?)
}

/// 宏参数的语法形态。
struct RawArgs {
    path: syn::LitStr,
    spec_tests: Option<bool>,
    name: Option<String>,
    parts: Option<Vec<String>>,
    params: Option<std::collections::BTreeMap<String, i64>>,
    host_abi: Option<String>,
    default_abi_target: Option<String>,
    runtime_symbols: Option<String>,
}

impl syn::parse::Parse for RawArgs {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let path: syn::LitStr = input.parse()?;
        let mut spec_tests = None;
        let mut name = None;
        let mut parts = None;
        let mut params = None;
        let mut host_abi = None;
        let mut default_abi_target = None;
        let mut runtime_symbols = None;
        while !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break; // 允许尾随逗号
            }
            let key: syn::Ident = input.parse()?;
            input.parse::<syn::Token![=]>()?;
            match key.to_string().as_str() {
                "spec_tests" => spec_tests = Some(input.parse::<syn::LitBool>()?.value),
                "name" => name = Some(input.parse::<syn::LitStr>()?.value()),
                "host_abi" => host_abi = Some(input.parse::<syn::LitStr>()?.value()),
                "default_abi_target" => {
                    default_abi_target = Some(input.parse::<syn::LitStr>()?.value());
                }
                "runtime_symbols" => runtime_symbols = Some(input.parse::<syn::LitStr>()?.value()),
                "parts" => {
                    let arr = input.parse::<syn::ExprArray>()?;
                    let mut v = Vec::new();
                    for e in arr.elems {
                        match e {
                            syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Str(s),
                                ..
                            }) => v.push(s.value()),
                            other => {
                                return Err(syn::Error::new_spanned(
                                    other,
                                    "parts 的元素必须是字符串字面量（encode / decode / asm / tm）",
                                ));
                            }
                        }
                    }
                    parts = Some(v);
                }
                "params" => {
                    // `params = { xlen = 32, foo = 7 }`：花括号组里 `名字 = 整数`。
                    let content;
                    syn::braced!(content in input);
                    let mut map = std::collections::BTreeMap::new();
                    while !content.is_empty() {
                        let key: syn::Ident = content.parse()?;
                        content.parse::<syn::Token![=]>()?;
                        let lit: syn::LitInt = content.parse()?;
                        map.insert(key.to_string(), lit.base10_parse::<i64>()?);
                        if content.is_empty() {
                            break;
                        }
                        content.parse::<syn::Token![,]>()?;
                    }
                    params = Some(map);
                }
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!(
                            "未知参数 `{other}`（`isa_from_file!` 支持 `spec_tests = <bool>`、`name = \"…\"`、`parts = [\"encode\", …]`）"
                        ),
                    ));
                }
            }
        }
        Ok(Self {
            path,
            spec_tests,
            name,
            parts,
            params,
            host_abi,
            default_abi_target,
            runtime_symbols,
        })
    }
}

impl RawArgs {
    fn parse_checked(self) -> syn::Result<MacroArgs> {
        let parts = match &self.parts {
            Some(names) => Parts::from_names(names)
                .map_err(|e| syn::Error::new(proc_macro2::Span::call_site(), e))?,
            None => Parts::all(),
        };
        Ok(MacroArgs {
            path: self.path.value(),
            opts: ExpandOptions {
                spec_tests: self.spec_tests.unwrap_or(true),
                name: self.name,
                parts,
                params: self.params.unwrap_or_default(),
                host_abi: self.host_abi,
                default_abi_target: self.default_abi_target,
                runtime_symbols: self.runtime_symbols,
            },
        })
    }
}

/// 生成物落盘目录 = **`$OUT_DIR`**（cargo 为宿主包的所有目标设置，含 `tests/` 目标）。
///
/// 只有 build script 会调 [`pregenerate_host`]，因此这里必然有 `OUT_DIR`；缺它就是
/// 宿主没按要求接入（错误信息会点名）。
pub fn generated_dir() -> Result<std::path::PathBuf, String> {
    std::env::var("OUT_DIR")
        .map(std::path::PathBuf::from)
        .map_err(|_| {
            // 注意：**不要**用 Rust 字符串续行（行尾 `\`）拆长字符串——rust-analyzer 会把它
            // 判成 `Invalid escape`（见 docs/guides/rust-analyzer-notes.md §2）。写一行即可。
            "缺少 `OUT_DIR`：ISA 生成物必须由宿主的 build script 预生成（请在 build.rs 里调用 `forge_isa_dsl::pregenerate_host(&[\"src/isa.rs\"])`，见 docs/reference/isa-dsl.md「宿主接入」）".to_string()
        })
}

/// 生成物文件名：**只由参数决定**（TOML 路径 + 展开选项），与内容无关。
///
/// 见模块头"文件名为什么是参数哈希"。同名 ⇒ 同一调用点的同一变体，宏侧与 build
/// script 侧因此必然算出同一个名字。
pub fn generated_file_name(path: &str, opts: &ExpandOptions) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    opts.spec_tests.hash(&mut h);
    opts.name.hash(&mut h);
    opts.host_abi.hash(&mut h);
    opts.default_abi_target.hash(&mut h);
    opts.runtime_symbols.hash(&mut h);
    [
        opts.parts.encode,
        opts.parts.decode,
        opts.parts.asm,
        opts.parts.tm,
    ]
    .hash(&mut h);
    // 变体参数也参与命名（v19 V5）：同一份谱的不同变体不能互相覆盖。
    for (k, v) in &opts.params {
        k.hash(&mut h);
        v.hash(&mut h);
    }
    format!(
        "forge_gen_{}_{:016x}.rs",
        crate::resolve_mod_name(path, opts),
        h.finish()
    )
}

/// 写出规范化的 ISA 生成物；相同内容不触碰文件，唯一写者仍是 build script。
fn write_generated_file(
    dir: &std::path::Path,
    name: &str,
    path: &str,
    ts: &proc_macro2::TokenStream,
) -> Result<(), String> {
    let body = generated_body(path, ts);
    write_if_changed(&dir.join(name), body.as_bytes()).map(|_| ())
}

/// 写出一个分段片段（S1.2）；相同内容不触碰文件。
///
/// 片段文件**不加** `#[allow(warnings, clippy::all)]` 门闩——它们由主件的
/// `pub mod` 用 `include!` 拼进同一模块，模块级 lint 豁免对其内容生效；而
/// 门闩若直接包多个顶层项会变成非法语法（属性只能作用在单个项上）。
fn write_fragment_file(
    dir: &std::path::Path,
    name: &str,
    path: &str,
    ts: &proc_macro2::TokenStream,
) -> Result<(), String> {
    let header = format!(
        "// 由 forge-dsl 的 `isa_from_file!` 生成的分段片段（S1.2）——请勿手工编辑。\n// 源谱：{path}；由同目录主文件 `include!` 拼回同一模块。\n"
    );
    let syntax_tree = match syn::parse2::<syn::File>(ts.clone()) {
        Ok(t) => t,
        Err(e) => {
            let dump = std::env::temp_dir().join("forge_gen_fragment_parse_fail.rs");
            let _ = std::fs::write(&dump, ts.to_string());
            panic!(
                "生成物片段语法错误：谱 `{path}`：{e}\n（原文已写到 {}，可直接 rustc 它定位）",
                dump.display()
            );
        }
    };
    let body = format!("{header}{}", prettyplease::unparse(&syntax_tree));
    write_if_changed(&dir.join(name), body.as_bytes()).map(|_| ())
}

/// 按内容更新构建产物，返回是否写入。ISA 生成物与清单注册表共用同一原子写入契约。
///
/// 读取失败不能当作缓存未命中；仅文件不存在时允许创建。先比较完整字节，再在同一
/// 目录写临时文件并替换，读者不会看到半份产物，失败时保留原文件并清理临时件。
pub fn write_if_changed(target: &std::path::Path, body: &[u8]) -> Result<bool, String> {
    match std::fs::read(target) {
        Ok(previous) if previous == body => return Ok(false),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("无法读取生成物 {}：{e}", target.display())),
    }
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("无法创建生成物目录 {}：{e}", dir.display()))?;
    let name = target
        .file_name()
        .ok_or_else(|| format!("生成物路径缺少文件名：{}", target.display()))?
        .to_string_lossy();
    // 先写临时文件再 rename：cargo 并行编译的另一个目标不会读到写了一半的文件。
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, body) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("无法写生成物 {}：{e}", tmp.display()));
    }
    std::fs::rename(&tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("无法就位生成物 {}：{e}", target.display())
    })?;
    Ok(true)
}

/// 落盘件的正文（头部注释 + lint 门闩 + 生成 token）。
///
/// **正文写成 prettyplease 的规范形**（rustfmt 风格）：`$OUT_DIR` 里那份文件既是要人读的
/// （排查生成物）也是要编辑器解析的（rust-analyzer 对单行 1.4 MB 的 `include!` 目标给不出
/// 有意义的语法树/符号），紧凑 token 文本在这两件事上都不好用。
///
/// 两条不变量（守卫 `generated_file_is_a_faithful_rust_file`）：
/// ① 规范形 ⇒ **同一份谱每轮生成的字节稳定**（否则每次构建都重写一遍，rustc 每轮重编该模块）；
/// ② 与生成 token **是同一份程序**——比的是"两边各自的规范形"而不是 token 文本：
///    prettyplease 会把 `#[doc = r"…"]` 渲染成 `/// …`（解析回来是 `#[doc = "…"]`），
///    同一个字符串值的两种合法拼写。
///
/// 成本（dev 档、本机实测 2026-10-04）：三份发行谱 `syn::parse2` + `prettyplease::unparse`
/// 合计 ≈ 0.8 s（x86 1.40 MB token → 4.15 MB 文本，parse 0.58 s / unparse 0.20 s；
/// arm64 0.56 MB → 0.88 MB，0.28 s），11 份夹具谱可忽略；落盘件体积约为紧凑形的 3 倍。
fn generated_body(path: &str, ts: &proc_macro2::TokenStream) -> String {
    let header = format!(
        "// 由 forge-dsl 的 `isa_from_file!` 生成（v18 S10d）——请勿手工编辑。\n// 源谱：{path}；改谱后重新构建即会重新生成（TOML 由 include_bytes! 登记为编译依赖）。\n"
    );
    // **失败要能定位**（2026-10-13）：`syn::parse2` 的 `Error` 只给一句"expected …"，
    // 而生成物是 1.4 MB 的 token 流——没有谱名与原文根本找不到是哪个模板写坏了。
    // 这里在失败时把**谱名 + 紧凑 token 文本**落盘并打印路径（成功路径零开销）。
    let syntax_tree = match syn::parse2(lint_guard(ts)) {
        Ok(t) => t,
        Err(e) => {
            let dump = std::env::temp_dir().join("forge_gen_parse_fail.rs");
            let _ = std::fs::write(&dump, ts.to_string());
            panic!(
                "生成物语法错误：谱 `{path}`：{e}\n（原文已写到 {}，可直接 rustc 它定位）",
                dump.display()
            );
        }
    };
    format!("{header}{}", prettyplease::unparse(&syntax_tree))
}

/// **机器产物的 lint 门闩**：作为宏展开结果时 rustc/clippy 一律不 lint 生成物；
/// 改成 `include!` 后代码来自**文件**，这个豁免随之消失——实测 `cargo check
/// -p forge-codegen` 立刻多出 223 条风格类警告（`unused_parens` 191、
/// `non_snake_case` 6、`dead_code` 8…），会把 `-D warnings` 门禁打红。
/// 显式恢复"不 lint 生成物"这一语义：**不要**把它拆成"只列当前命中的 lint"——
/// 生成物随谱/部件变化会不断命中新 lint，拆开等于给门禁加一份永远追不上的维护负担。
fn lint_guard(ts: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
    quote::quote! {
        #[allow(warnings, clippy::all)]
        #ts
    }
}

/// 展开结果本身：**只有一句** `include!(concat!(env!("OUT_DIR"), "/<文件名>"))`。
///
/// 这是 S10d 的全部目的——交给 rust-analyzer 的展开从 1.0 MB token 变成 2 个 token，
/// 生成物改由文件承载（同文本，RA 走常规文件解析路径，零语法错误）。
fn include_tokens(name: &str) -> proc_macro2::TokenStream {
    let suffix = syn::LitStr::new(&format!("/{name}"), proc_macro2::Span::call_site());
    quote::quote! {
        include!(concat!(env!("OUT_DIR"), #suffix));
    }
}

/// **`isa_from_file!` 的展开入口（v18 S10d）**：生成物已在 `$OUT_DIR`（由 build script
/// 预生成），这里只发一句 `include!`。
///
/// 文件不存在 ⇒ 明确报错（fail-closed），而不是悄悄让生成模块变空——空模块会让下游
/// 几十个文件报 "unresolved import"，比一条点名原因的错误难查得多。
pub fn expand_file_emitted(args: &MacroArgs) -> Result<proc_macro2::TokenStream, String> {
    let dir = generated_dir()?;
    let name = generated_file_name(&args.path, &args.opts);
    let file = dir.join(&name);
    if !file.is_file() {
        return Err(format!(
            "找不到 ISA 生成物 {}（谱 `{}`）。请把这处 ISA 声明放入 build script 的 `forge_isa_dsl::pregenerate_host(&[\"src/isa.rs\"])` 输入文件或目录，并在 Cargo.toml 的 `[build-dependencies]` 里加 `forge-isa-dsl`（见 docs/reference/isa-dsl.md「宿主接入」）。",
            file.display(),
            args.path
        ));
    }
    Ok(include_tokens(&name))
}

/// **build script 入口**：为显式声明的文件或目录中的 `isa_from_file!` 预生成文件。
///
/// 必须在 build script 里调用（见模块头"为什么由 build script 生成"），并在同一个
/// `Cargo.toml` 里让 `[build-dependencies]` 指向本 crate。返回预生成的调用点数。
///
/// 路径相对 `CARGO_MANIFEST_DIR`；目录递归扫描 `.rs` 并登记目录依赖，新文件也会触发
/// 生成。只把 ISA 声明目录作为输入，普通测试通过 `include!` 引入声明，避免每次
/// 保存测试都使整个库重编。同参数的调用只生成一次，返回值仍统计全部调用点。
pub fn pregenerate_host(sources: &[&str]) -> Result<usize, String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| {
        "pregenerate_host 必须在 cargo build script 里调用（缺 CARGO_MANIFEST_DIR）".to_string()
    })?;
    let root = std::path::PathBuf::from(manifest);
    let dir = generated_dir()?;
    let mut count = 0usize;
    let mut generated = std::collections::BTreeSet::new();
    for file in host_sources(&root, sources)? {
        println!("cargo:rerun-if-changed={}", file.display());
        for args in calls_in_file(&file)? {
            count += 1;
            if generated.insert(generated_file_name(&args.path, &args.opts)) {
                // 声明目录里的谱是测试夹具：小，不值得分段。
                pregenerate_inline(&args, &dir)?;
            }
        }
    }
    Ok(count)
}

/// 严格收集声明输入；不静默忽略缺失目录、坏目录项或无法读取的声明。
fn host_sources(
    root: &std::path::Path,
    sources: &[&str],
) -> Result<Vec<std::path::PathBuf>, String> {
    let mut out = std::collections::BTreeSet::new();
    let mut stack: Vec<_> = sources.iter().map(|source| root.join(source)).collect();
    while let Some(path) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("无法读取 ISA 声明输入 {}：{e}", path.display()))?;
        if metadata.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            let entries = std::fs::read_dir(&path)
                .map_err(|e| format!("无法扫描 ISA 声明目录 {}：{e}", path.display()))?;
            for entry in entries {
                let entry = entry
                    .map_err(|e| format!("无法读取 ISA 声明目录项 {}：{e}", path.display()))?;
                let kind = entry.file_type().map_err(|e| {
                    format!("无法读取 ISA 声明类型 {}：{e}", entry.path().display())
                })?;
                if kind.is_dir() || entry.path().extension().is_some_and(|x| x == "rs") {
                    stack.push(entry.path());
                }
            }
        } else if metadata.is_file() && path.extension().is_some_and(|x| x == "rs") {
            out.insert(path);
        } else {
            return Err(format!(
                "ISA 声明输入必须是普通 .rs 文件或目录：{}",
                path.display()
            ));
        }
    }
    Ok(out.into_iter().collect())
}

/// 声明文件的语法或宏参数错误必须在构建阶段指出，避免沿用旧生成物。
fn calls_in_file(file: &std::path::Path) -> Result<Vec<MacroArgs>, String> {
    let src = std::fs::read_to_string(file)
        .map_err(|e| format!("无法读取 ISA 声明 {}：{e}", file.display()))?;
    if !src.contains("isa_from_file") {
        return Ok(Vec::new());
    }
    let ast =
        syn::parse_file(&src).map_err(|e| format!("ISA 声明语法错误 {}：{e}", file.display()))?;
    let mut calls = Vec::new();
    collect_calls(&ast, &mut calls);
    calls
        .into_iter()
        .map(|tokens| {
            parse_macro_args(tokens)
                .map_err(|e| format!("ISA 声明参数错误 {}：{e}", file.display()))
        })
        .collect()
}

/// 收集 AST 里所有 `…isa_from_file!(…)` 的实参 token。
fn collect_calls(ast: &syn::File, out: &mut Vec<proc_macro2::TokenStream>) {
    use syn::visit::Visit;
    struct V<'a>(&'a mut Vec<proc_macro2::TokenStream>);
    impl<'a, 'ast> Visit<'ast> for V<'a> {
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            if m.path
                .segments
                .last()
                .is_some_and(|s| s.ident == "isa_from_file")
            {
                self.0.push(m.tokens.clone());
            }
            syn::visit::visit_macro(self, m);
        }
    }
    V(out).visit_file(ast);
}

/// 为单个调用点生成并落盘（只由 build script 调用）。返回落盘文件名。
///
/// **S1.2 分段**：发行后端（`isa/manifest.toml` 驱动的那几条）按部件/op 族落成
/// 多文件，主件用 `include!` 拼回同一模块。生成物内容与单文件完全相同。
pub fn pregenerate(args: &MacroArgs, dir: &std::path::Path) -> Result<String, String> {
    pregenerate_impl(args, dir, true)
}

/// 单文件落盘：测试夹具/外部宿主用。小谱分段只增加文件 I/O，没有冷检查收益。
pub fn pregenerate_inline(args: &MacroArgs, dir: &std::path::Path) -> Result<String, String> {
    pregenerate_impl(args, dir, false)
}

fn pregenerate_impl(
    args: &MacroArgs,
    dir: &std::path::Path,
    segmented: bool,
) -> Result<String, String> {
    // 所有预生成入口共享完整依赖登记，包含谱的递归 include 分片。
    for source in crate::spec_source_files(&args.path)? {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    let name = generated_file_name(&args.path, &args.opts);
    if !segmented {
        let ts = crate::expand_file(&args.path, &args.opts)?;
        write_generated_file(dir, &name, &args.path, &ts)?;
        return Ok(name);
    }
    let stem = name.strip_suffix(".rs").unwrap_or(&name);
    // 片段必须先于主件落盘——主件的 `include!` 指向它们，rust-analyzer 与本轮
    // rustc 都要能直接打开。
    let expansion = crate::expand_file_segmented(&args.path, &args.opts, stem)?;
    for (suffix, ts) in &expansion.fragments {
        write_fragment_file(dir, &format!("{stem}.{suffix}.rs"), &args.path, ts)?;
    }
    write_generated_file(dir, &name, &args.path, &expansion.main)?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    fn opts() -> ExpandOptions {
        ExpandOptions::new()
    }

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("forge_s10d_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// 宏参数解析：路径 + 四个选项；未知键/坏元素报错。
    #[test]
    fn macro_args_parse() {
        let a = parse_macro_args(quote! {
            "isa/x86.toml", spec_tests = false,
            name = "demo", parts = ["encode", "asm"],
            params = { xlen = 32, ext = 7 },
        })
        .expect("完整参数");
        assert_eq!(a.path, "isa/x86.toml");
        assert!(!a.opts.spec_tests);
        assert_eq!(a.opts.name.as_deref(), Some("demo"));
        assert_eq!(a.opts.parts.names(), "encode, asm");
        // 变体参数（v19 V5）：`params = { 名字 = 整数 }`，进展开选项与生成物命名哈希。
        assert_eq!(a.opts.params.get("xlen"), Some(&32));
        assert_eq!(a.opts.params.get("ext"), Some(&7));

        let e = parse_macro_args(quote! { "x.toml", nope = 1 })
            .unwrap_err()
            .to_string();
        assert!(e.contains("未知参数"), "{e}");
        let e = parse_macro_args(quote! { "x.toml", params = { xlen = "32" } })
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("expected integer") || e.contains("integer"),
            "{e}"
        );
        let e = parse_macro_args(quote! { "x.toml", parts = [1] })
            .unwrap_err()
            .to_string();
        assert!(e.contains("字符串字面量"), "{e}");
        let e = parse_macro_args(quote! { "x.toml", parts = [] })
            .unwrap_err()
            .to_string();
        assert!(e.contains("空数组"), "{e}");
    }

    /// S10d：展开结果**只有一句** `include!(concat!(env!("OUT_DIR"), "…"))`——这是"生成物不再
    /// 作为宏展开结果交给 RA"的全部机制。
    #[test]
    fn emitted_expansion_is_a_single_include() {
        let flat =
            |ts: &proc_macro2::TokenStream| ts.to_string().split_whitespace().collect::<String>();
        assert_eq!(
            flat(&include_tokens("forge_gen_x_1.rs")),
            "include!(concat!(env!(\"OUT_DIR\"),\"/forge_gen_x_1.rs\"));"
        );
    }

    /// S10d 关键不变量：文件名**只由参数决定**——同参数同名字（宏侧与 build script 侧
    /// 必须算出同一个名字），选项不同（`spec_tests`/`name`/`parts`）必须分开落盘，
    /// 否则同一份谱的不同变体互相覆盖。
    #[test]
    fn file_name_is_a_function_of_args_only() {
        let p = "isa/demo.toml";
        let base = generated_file_name(p, &opts());
        assert_eq!(base, generated_file_name(p, &opts()), "同参数必须同名");
        assert!(
            base.starts_with("forge_gen_demo_") && base.ends_with(".rs"),
            "{base}"
        );

        let mut o = opts();
        o.spec_tests = false;
        assert_ne!(base, generated_file_name(p, &o), "spec_tests 不同必须分开");
        let mut o = opts();
        o.name = Some("other".into());
        assert_ne!(base, generated_file_name(p, &o), "name 不同必须分开");
        let mut o = opts();
        o.host_abi = Some("crate::host_reference".into());
        assert_ne!(
            base,
            generated_file_name(p, &o),
            "宿主工厂不同不能共用生成物"
        );
        let mut o = opts();
        o.parts.encode = false;
        let mut default_target = opts();
        default_target.default_abi_target = Some("crate::compile_environment".into());
        assert_ne!(
            base,
            generated_file_name(p, &default_target),
            "默认 ABI 环境工厂不同不能共用生成物"
        );
        assert_ne!(base, generated_file_name(p, &o), "parts 不同必须分开");
        let mut o = opts();
        o.runtime_symbols = Some("crate::runtime_symbols".into());
        assert_ne!(base, generated_file_name(p, &o), "运行时工厂不同必须分开");
        // 变体参数不同 ⇒ 不同文件（同一份谱的两个变体不能互相覆盖，v19 V5）。
        let mut o = opts();
        o.params.insert("xlen".into(), 32);
        let x32 = generated_file_name(p, &o);
        assert_ne!(base, x32, "params 不同必须分开");
        let mut o2 = opts();
        o2.params.insert("xlen".into(), 64);
        assert_ne!(
            x32,
            generated_file_name(p, &o2),
            "同一参数不同取值也必须分开"
        );
        assert_eq!(
            x32,
            generated_file_name(p, &o),
            "同参数必须同名（宏侧与 build script 侧一致）"
        );
        assert_ne!(
            base,
            generated_file_name("isa/other.toml", &opts()),
            "路径不同必须分开"
        );
    }

    /// S10d：落盘件是**合法 Rust 文件**、是 **prettyplease 的规范形**，且与生成 token
    /// **是同一份程序**。
    ///
    /// 规范形（`unparse(parse(落盘件))` 逐字节等于落盘件）保证**同一份谱每次生成的字节稳定**
    /// ——否则每次构建都重写一遍，rustc 每轮重编这个生成模块。
    ///
    /// 忠实性**不能**直接比 token 文本：prettyplease 会把 `#[doc = r"…"]` 渲染成 `/// …`，
    /// 解析回来是 `#[doc = "…"]`——同一个字符串值的两种合法拼写（实测差异仅此一处）。
    /// 故两边都过一遍 `syn::parse_file` + `prettyplease`（即"同一个程序的规范形"）再比。
    #[test]
    fn generated_file_is_a_faithful_rust_file() {
        let dir = tmp_dir("unit");
        let ts = quote! {
            pub mod demo {
                /// 文档注释也要能往返。
                pub fn f(x: u32) -> u32 {
                    if (x > 0) { x } else { 0 }
                }
            }
        };
        let name = generated_file_name("isa/demo.toml", &opts());
        write_generated_file(&dir, &name, "isa/demo.toml", &ts).expect("落盘");

        let text = std::fs::read_to_string(dir.join(&name)).expect("读回");
        assert!(text.starts_with("// 由 forge-dsl"), "{text}");
        assert!(text.contains("pub mod demo"), "{text}");
        let parsed = syn::parse_file(&text).expect("落盘件必须是合法文件");
        let body = prettyplease::unparse(&parsed);
        assert!(
            text.ends_with(&body),
            "落盘件正文必须是 prettyplease 的规范形：\n{text}"
        );
        let from_tokens: syn::File = syn::parse2(lint_guard(&ts)).expect("生成 token 是合法文件");
        assert_eq!(
            prettyplease::unparse(&from_tokens),
            body,
            "落盘件的程序必须与生成 token 一致（规范化后逐字节相等）"
        );
        // 固定一个旧时间戳，避免快文件系统上同一时钟刻度掩盖重复写入。
        let file = std::fs::File::options()
            .write(true)
            .open(dir.join(&name))
            .unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(946684800)),
        )
        .unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        drop(file);
        write_generated_file(&dir, &name, "isa/demo.toml", &ts).expect("相同内容再次生成");
        assert_eq!(
            std::fs::metadata(dir.join(&name))
                .unwrap()
                .modified()
                .unwrap(),
            modified
        );
        let changed = quote! { pub mod demo { pub fn f(x: u32) -> u32 { x + 1 } } };
        write_generated_file(&dir, &name, "isa/demo.toml", &changed).expect("替换改变的生成内容");
        let updated = std::fs::read_to_string(dir.join(&name)).unwrap();
        assert_ne!(text, updated);
        syn::parse_file(&updated).expect("替换后的文件也必须完整且合法");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "不遗留临时件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 声明目录增删、嵌套文件和直接文件输入都被发现，普通测试目录不会混入依赖。
    #[test]
    fn declared_sources_discover_new_files_and_reject_missing_inputs() {
        let root = tmp_dir("sources");
        std::fs::create_dir_all(root.join("isa/nested")).unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("isa/a.rs"), "").unwrap();
        std::fs::write(root.join("isa/spec.toml"), "").unwrap();
        std::fs::write(root.join("tests/ordinary.rs"), "").unwrap();
        let inputs = ["isa", "isa/a.rs"];
        assert_eq!(
            host_sources(&root, &inputs).unwrap(),
            vec![root.join("isa/a.rs")]
        );
        let new_file = root.join("isa/nested/b.rs");
        std::fs::write(
            &new_file,
            r#"forge_dsl::isa_from_file!("b.toml", params = { xlen = 32 }, parts = ["encode"]);"#,
        )
        .unwrap();
        assert_eq!(
            host_sources(&root, &inputs).unwrap(),
            vec![root.join("isa/a.rs"), new_file.clone()]
        );
        let calls = calls_in_file(&new_file).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].opts.params["xlen"], 32);
        assert_eq!(calls[0].opts.parts.names(), "encode");
        std::fs::remove_file(&new_file).unwrap();
        assert_eq!(
            host_sources(&root, &inputs).unwrap(),
            vec![root.join("isa/a.rs")]
        );
        assert!(
            host_sources(&root, &["missing"])
                .unwrap_err()
                .contains("missing")
        );
        assert!(host_sources(&root, &["isa/spec.toml"]).is_err());
        std::fs::write(
            &new_file,
            r#"forge_dsl::isa_from_file!("b.toml", wrong = true);"#,
        )
        .unwrap();
        assert!(calls_in_file(&new_file).unwrap_err().contains("b.rs"));
        std::fs::write(&new_file, "forge_dsl::isa_from_file!(").unwrap();
        assert!(calls_in_file(&new_file).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 无法读取的目标不能被当作不存在而覆盖，错误需要包含实际路径。
    #[test]
    fn generated_write_preserves_unreadable_target() {
        let dir = tmp_dir("write_error");
        std::fs::create_dir_all(&dir).unwrap();
        let error = write_if_changed(&dir, b"generated").unwrap_err();
        assert!(error.contains(&dir.display().to_string()), "{error}");
        assert!(dir.is_dir());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S10d：**未接入 build script / 生成物缺失**时宏必须 fail-closed 并给出可操作的接入两步，
    /// 而不是悄悄让生成模块变空（空模块会让下游几十个文件报 unresolved import，更难查）。
    ///
    /// 两条失败路径都算通过：本 crate 的测试进程没有 `OUT_DIR`（缺环境变量），宿主编译里则是
    /// 文件不存在——两条消息都必须点名"build script + `pregenerate_host` + 参考文档"。
    #[test]
    fn missing_generated_file_is_fail_closed_with_hint() {
        let args = MacroArgs {
            path: "isa/x86.toml".into(),
            opts: opts(),
        };
        let e = match expand_file_emitted(&args) {
            Ok(_) => panic!("生成物不存在时不该成功"),
            Err(e) => e,
        };
        assert!(e.contains("build script"), "{e}");
        assert!(e.contains("pregenerate_host"), "{e}");
        assert!(e.contains("docs/reference/isa-dsl.md"), "{e}");
    }

    /// S10d：宿主扫描真的能找到 `isa_from_file!` 调用（守卫 build script 预生成的前提）。
    #[test]
    fn host_scan_finds_calls() {
        let ast = syn::parse_file(
            r#"
            forge_dsl::isa_from_file!("a.toml", spec_tests = false);
            mod m { use forge_dsl::isa_from_file as x; }
            fn f() { forge_dsl::isa_from_file!("b.toml", parts = ["asm"]); }
            "#,
        )
        .expect("测试源码");
        let mut calls = Vec::new();
        collect_calls(&ast, &mut calls);
        assert_eq!(calls.len(), 2, "应找到 2 处调用（`use` 不算）");
        let a = parse_macro_args(calls[0].clone()).expect("第一个");
        assert_eq!(a.path, "a.toml");
        let b = parse_macro_args(calls[1].clone()).expect("第二个");
        assert_eq!(b.path, "b.toml");
        assert_eq!(b.opts.parts.names(), "asm");
    }
}
