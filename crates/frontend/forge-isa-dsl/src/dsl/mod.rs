//! ISA-DSL — 唯一 ISA-DSL 语法（严格 TOML）。
//!
//! 与 v11 的关系：**无兼容**。v11 的 `encoding` 字符串、`@原语`、紧凑 `fields` 串、
//! `when` 谓词串全部移除；本模块是唯一模型，forge-dsl 代码生成直接消费本模型
//! （v11 文件解析必然失败——`deny_unknown_fields`）。v11 语法层已物理删除。
//!
//! 模型范围：`[meta]` / `[reg.*]` / `[conventions.bitfields]`（+modrm）/
//! `[operand.<名字>]` / `[form.<名>]`（语义键）/ `[inst.<名>]` /
//! `[family.<名>]`（共享 `asm` 宏 + `rows`，唯一复用机制）/ `[[lower.<op>]]`（符号化操作数）/
//! `[abi]` / `[emit]`；
//! 代码生成见 `codegen`（自包含 encode/decode/asm + TargetMachine 集成层）。

#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod codegen;
pub(crate) mod diag;
pub(crate) mod doc;
pub(crate) mod enum_decl;
pub(crate) mod expr;
pub(crate) mod field_decl;
pub(crate) mod inline_ops;
pub(crate) mod match_tree;
pub(crate) mod model;
pub(crate) mod operand_decl;
mod parse;
pub(crate) mod pred;
mod prefix;
pub(crate) mod register_alloc;
pub(crate) mod shared;
pub(crate) mod stream_decl;
pub(crate) mod template_macro;
pub(crate) mod validate;

#[cfg(test)]
mod arbitrary_isa_tests;
#[cfg(test)]
mod decl_order_tests;
#[cfg(test)]
mod diag_matrix_tests;
#[cfg(test)]
mod integer_caps_tests;
#[cfg(test)]
mod template_tests;
#[cfg(test)]
mod tests;

pub(crate) use model::IsaModel;
pub(crate) use parse::parse;

/// 测试与发行宏共用 include/override 组合；测试修改的是已合并源文本。
#[cfg(test)]
pub(crate) fn test_spec_source(name: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../isa");
    crate::loader::LoadedSpec::load(&root.join(name))
        .expect("读取并组合发行谱")
        .text
}

/// ISA-DSL 错误：解析（TOML 语法/结构）与语义校验。
///
/// `line`/`col` 是 **ISA TOML 内**的 1-based 位置；`isa_from_file!` 拼上文件绝对路径后
/// 构成可点击的 `路径:行:列`。
///
/// **S1 起校验错误是多条**：`Validation.msg` 是全部消息（`\n` 连接，便于既有
/// `msg.contains(...)` 断言），结构化明细在 `diags` 里；`Display` 用无路径形态渲染
/// （`行:列: 码: 消息`），`render(Some(path))` 给宏用（每行带可点击路径）。
#[derive(Debug, thiserror::Error)]
pub enum DslError {
    #[error("{line}:{col}: DSL-TOML: {msg}")]
    Parse {
        line: usize,
        col: usize,
        msg: String,
    },
    #[error("{}", render_diags(.diags, *dropped, None))]
    Validation {
        line: usize,
        col: usize,
        msg: String,
        diags: Vec<diag::Diag>,
        /// 被上限丢弃的条数（渲染尾巴用）。
        dropped: usize,
    },
}

/// 渲染诊断集合（`path = None` 时不加路径前缀）。
pub(crate) fn render_diags(
    diags: &[diag::Diag],
    dropped: usize,
    path: Option<&std::path::Path>,
) -> String {
    diag::render(diags, dropped, path)
}

impl DslError {
    /// 渲染成可点击文本（宏路径用 `Some(isa_path)`）。
    pub(crate) fn render(&self, path: Option<&std::path::Path>) -> String {
        match self {
            DslError::Parse { line, col, msg } => match path {
                Some(p) => format!("{}:{line}:{col}: DSL-TOML: {msg}\n", p.display()),
                None => format!("{line}:{col}: DSL-TOML: {msg}\n"),
            },
            DslError::Validation { diags, dropped, .. } => render_diags(diags, *dropped, path),
        }
    }

    /// 结构化诊断（`Parse` 只有一条）。
    pub(crate) fn diags(&self) -> Vec<diag::Diag> {
        match self {
            DslError::Parse { line, col, msg } => vec![diag::Diag {
                code: "DSL-TOML",
                line: *line,
                col: *col,
                msg: msg.clone(),
                notes: Vec::new(),
            }],
            DslError::Validation { diags, .. } => diags.clone(),
        }
    }
}

/// 解析 + 语义校验一步到位（`isa_from_file!` 与单测的入口）。
///
/// 校验**收集全部错误**（按节 + 逐条），一次返回；`Parse` 仍是单条（TOML 语法错
/// 没法继续解析）。
pub(crate) fn parse_and_validate(source: &str) -> Result<IsaModel, DslError> {
    parse_and_validate_opts(source, &validate::ValidateOpts::default())
}

/// 带档位的解析 + 校验（v19 V6b：`--strict-overlap`）。
pub(crate) fn parse_and_validate_opts(
    source: &str,
    opts: &validate::ValidateOpts,
) -> Result<IsaModel, DslError> {
    parse_and_validate_projected(source, opts).map(|(m, _)| m)
}

/// 带档位的解析 + 校验 + **变体投影报告**（v19 V5，CLI `insts --params` 用）。
pub(crate) fn parse_and_validate_projected(
    source: &str,
    opts: &validate::ValidateOpts,
) -> Result<(IsaModel, validate::Projection), DslError> {
    let mut model = parse(source)?;
    let mut idx = diag::DeclIndex::build(source);
    idx.register_families(&model, source);
    let mut diags = diag::Diags::new();
    // v22：操作数声明与字段绑定**从 asm 模板就地抽取**（`{名字:槽[:角色]}` / `{名字:槽@字段}`）。
    // ——**必须最先做**：`segments` 降级（下一行）就要读 `inst.bind`/`inst.ops`（x86 的内存形态
    // 指令是段形态，读不到绑定就会退回"rm = 最后操作数"并按 reg 槽校验 ⇒ 误报）。
    if let Err(msg) = inline_ops::extract_inline_ops(&mut model) {
        diags.push_anchored(&idx, &msg);
    }
    // v21 W4：`segments`（stream 形态）降级回语义键 + 段内位域并入 `fields`
    //——**先做**：W2 的字段展开要读它。
    if let Err(msg) = stream_decl::lower_stream_forms(&mut model) {
        diags.push_anchored(&idx, &msg);
    } // v21 W3b：`[enum.<表名>]` 降级回内部三张表（cond / bitsets / imm_names）——**先做**，
    // 操作数降级与后续校验都读它们。
    if let Err(msg) = enum_decl::lower_enum_layer(&mut model) {
        diags.push_anchored(&idx, &msg);
    }
    // v21 W3：`[operand.<名字>]` 降级成内部槽数组（**先做**：字段展开与校验都读它）。
    if let Err(msg) = operand_decl::lower_operand_layer(&mut model) {
        diags.push_anchored(&idx, &msg);
    }
    // 命名位集合 / 命名立即数的**摊平**读的是 `operand_slots` ⇒ 必须在降级之后再跑一遍
    //（`parse()` 里那次现在读不到槽——它是 `[operand.<名字>]` 降级出来的）。
    if let Err(msg) = model
        .resolve_bitset_tables()
        .and_then(|()| model.resolve_imm_name_tables())
    {
        diags.push_anchored(&idx, &msg);
    }
    // v21 W2：`[form.<名>].fields` 展开进内部表示（位域表 / opcode_field / operand_fields）。
    if let Err(msg) = field_decl::lower_field_syntax(&mut model) {
        diags.push_anchored(&idx, &msg);
    }
    // 变体投影（v19 V5）在**校验之前**：投影掉的东西不该再报它的错。
    let projection = match validate::apply_variants(&mut model, &opts.params) {
        Ok(p) => p,
        Err(msg) => {
            diags.push_anchored(&idx, &msg);
            validate::Projection::default()
        }
    };
    validate::validate_all(&model, &idx, &mut diags, opts);
    if diags.is_empty() {
        return Ok((model, projection));
    }
    let first = diags.iter().next().expect("非空");
    let (line, col) = (first.line, first.col);
    let msg = diags
        .iter()
        .map(|d| d.msg.clone())
        .collect::<Vec<_>>()
        .join("\n");
    Err(DslError::Validation {
        line,
        col,
        msg,
        dropped: diags.dropped(),
        diags: diags.into_items(),
    })
}
