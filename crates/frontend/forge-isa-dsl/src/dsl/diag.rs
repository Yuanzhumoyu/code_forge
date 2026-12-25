//! 诊断定位与**多错误收集**（v18 S1）。
//!
//! # 为什么要重写
//!
//! 旧实现（v12–v17）有两个硬伤：
//!
//! 1. **fail-fast**：`validate()` 顺序调用 14 个校验器、每个返回 `Result<(), String>`，
//!    一次只报第一条——改一份 3,000 行的 ISA 谱要来回十几轮；
//! 2. **启发式定位**：靠 `source.find("name = \"X\"")` 回找行号，同名或同名前缀会指错，
//!    抽不出名字就退化成 `1:1`（实测：`[stack].align` 的错误只能指到文件第一行）。
//!
//! 现在的做法：**一次预扫建立声明索引**（`DeclIndex`：节 + 名字 → 精确行列），
//! 校验器把消息压进 `Diags`（带上节级错误码），最后由 [`Diags::render`] 一次渲染成
//! 多行 `路径:行:列: 码: 消息`。索引里同一名字有多处声明时，附注"另一处声明在 行:列"
//! ——重复声明这类错误因此能一次指出两处。
//!
//! 消息格式约定（沿用 既有约定，校验器只需照旧写前缀）：
//! `[inst.NAME]: …` / `[form.NAME]: …` / `[operand.<名字>] #i ('NAME'): …` /
//! `[[lower.OP]]: …` / `[reg.NAME]: …` / `[stack].key …` / `树型匹配 #i: …`。

use std::collections::BTreeMap;

/// 单次编译最多报多少条（超出只计数，避免一屏几千条）。
pub(crate) const MAX_DIAGS: usize = 32;

/// 一条诊断：节级错误码 + (行, 列) + 消息（消息里已含声明路径前缀）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub code: &'static str,
    pub line: usize,
    pub col: usize,
    pub msg: String,
    /// 附注（如"另一处声明在 12:1"）。
    pub notes: Vec<String>,
}

/// 收集器：按声明顺序累积诊断，超出上限后只计数。
#[derive(Debug, Default)]
pub struct Diags {
    items: Vec<Diag>,
    dropped: usize,
}

impl Diags {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, code: &'static str, line: usize, col: usize, msg: impl Into<String>) {
        if self.items.len() >= MAX_DIAGS {
            self.dropped += 1;
            return;
        }
        self.items.push(Diag {
            code,
            line,
            col,
            msg: msg.into(),
            notes: Vec::new(),
        });
    }

    /// 用声明索引把一条"裸消息"（含前缀约定）变成带精确位置的诊断。
    pub fn push_anchored(&mut self, idx: &DeclIndex, msg: &str) {
        let (_, name) = parse_prefix(msg);
        let expanded = name
            .as_ref()
            .and_then(|name| idx.inst_origins.get(name))
            .map(|origin| format!("{msg}\n{origin}"));
        self.push_resolved(idx.anchor(msg), expanded.as_deref().unwrap_or(msg));
    }

    /// 重复声明专用：诊断落在**最后一处**声明上，并附注首次声明位置。
    pub fn push_duplicate(&mut self, idx: &DeclIndex, msg: &str) {
        let mut a = idx.anchor(msg);
        if let Some(last) = a.other_decls.pop() {
            let firsts = std::mem::replace(&mut a.other_decls, vec![(a.line, a.col)]);
            let _ = firsts;
            a.line = last.0;
            a.col = last.1;
        }
        self.push_resolved(a, msg);
    }

    fn push_resolved(&mut self, anchor: Anchor, msg: &str) {
        let mut diag = Diag {
            code: anchor.code,
            line: anchor.line,
            col: anchor.col,
            msg: msg.to_string(),
            notes: Vec::new(),
        };
        for (l, c) in anchor.other_decls {
            diag.notes.push(format!("同名声明也出现在 {l}:{c}"));
        }
        if self.items.len() >= MAX_DIAGS {
            self.dropped += 1;
        } else {
            self.items.push(diag);
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 逐条遍历（单测/驱动用）。
    pub fn iter(&self) -> impl Iterator<Item = &Diag> {
        self.items.iter()
    }

    /// 被上限丢弃的条数（渲染时给"另有 N 条"）。
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// 取出全部诊断（交给 `DslError::Validation`）。
    pub fn into_items(self) -> Vec<Diag> {
        self.items
    }

    /// 渲染为可点击的多行文本。`path = None` 时不加路径前缀（单测/Display 用）。
    pub fn render_with(&self, path: Option<&std::path::Path>) -> String {
        render(&self.items, self.dropped, path)
    }

    /// 渲染为可点击的多行文本（带路径；`isa_from_file!` 用）。
    pub fn render(&self, path: &std::path::Path) -> String {
        self.render_with(Some(path))
    }
}

/// 渲染诊断集合（`path = None` → 无路径前缀；`dropped > 0` → 追加计数尾巴）。
pub(crate) fn render(items: &[Diag], dropped: usize, path: Option<&std::path::Path>) -> String {
    let mut out = String::new();
    for d in items {
        match path {
            Some(p) => out.push_str(&format!(
                "{}:{}:{}: {}: {}\n",
                p.display(),
                d.line,
                d.col,
                d.code,
                d.msg
            )),
            None => out.push_str(&format!("{}:{}: {}: {}\n", d.line, d.col, d.code, d.msg)),
        }
        for n in &d.notes {
            out.push_str(&format!("  = 注：{n}\n"));
        }
    }
    if dropped > 0 {
        out.push_str(&format!(
            "（另有 {dropped} 条错误未列出；上限 {MAX_DIAGS} 条）\n"
        ));
    }
    out
}

/// 声明在源里的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

/// 锚定结果：位置 + 节级错误码 + 同名其它声明。
#[derive(Debug, Clone)]
pub struct Anchor {
    pub code: &'static str,
    pub line: usize,
    pub col: usize,
    /// 除首个之外的其它同名声明（重复声明诊断用）。
    pub other_decls: Vec<(usize, usize)>,
}

/// 节名 → 错误码（粗粒度、稳定；细粒度信息在消息里）。
pub(crate) fn section_code(kind: &str) -> &'static str {
    match kind {
        "meta" => "DSL-META",
        "encoding" => "DSL-ENCODING",
        "reg" => "DSL-REG",
        "stack" => "DSL-STACK",
        "types" => "DSL-TYPES",
        // v21 W9：三节迁入 `[machine.*]`，码不变。
        "machine.stack" => "DSL-STACK",
        "machine.classes" => "DSL-TYPES",
        "machine.text" => "DSL-EMIT",
        "machine.spill" => "DSL-SPILL",
        "conventions" => "DSL-CONV",
        // v26 M1：两个 kind 以前**没有映射**，于是 `[operand.<名>]` 与 `[machine]` 的诊断一律落到
        // `DSL-OTHER`——而文档一直承诺 `DSL-SLOT` / `DSL-ABI`（「出现 DSL-OTHER 就是消息缺前缀」
        // 的判据因此被反用）。现在补齐：`operand_slots` 是 `parse_prefix` 对 `[operand.<名>]`
        // 给出的 kind；`machine` 是裸 `[machine]`（寄存器名未在 `[reg.*]` 声明这类）。
        // 码名取**节名**：`DSL-SLOT` 沿用（operand = 操作数槽，名副其实），旧的 `DSL-ABI` 改名为
        // `DSL-MACHINE`（`[abi]` 节 v20 A5-3 已整节删除，用 `DSL-ABI` 指 `[machine]` 会误导）。
        // `[operand.<名>]` 有两种前缀形态：带 `('名字')` 尾巴的走 `operand_slots`，
        // 不带尾巴的走通用分支得到 `operand`——两者都是操作数槽节，都要落到 `DSL-SLOT`
        //（实测：漏了 `operand` 时"槽宽为 0"仍报 `DSL-OTHER`）。
        "operand" => "DSL-SLOT",
        "operand_slots" => "DSL-SLOT",
        "machine" => "DSL-MACHINE",
        // v21 W10：表头即名字的两张表（`[form.<名>]` / `[inst.<名>]`）。
        "form" => "DSL-FORM",
        "inst" => "DSL-INST",
        // v21 W5：族降级来的载体锚到 `[family.<名>]`，码与模板同族。
        "family" => "DSL-TEMPLATE",
        "reloc" => "DSL-RELOC",
        "pred" => "DSL-DERIVE",
        "asm.pseudo" => "DSL-PSEUDO",
        // v22：选择层（`[[lower.<名字>]]`）三种形态共用 `lower`；树模式的诊断标签是
        // 「树型匹配 #i」（它写在 `[[lower.<名>]]` 块里，但判定与裁决序是独立一档）。
        "lower" => "DSL-LOWER",
        "emit" => "DSL-EMIT",
        "spill" => "DSL-SPILL",
        "include" => "DSL-INCLUDE",
        _ => "DSL-OTHER",
    }
}

/// 声明索引：一次预扫，把"节 + 名字 → 位置"记下来。
///
/// 键空间（与校验器的消息前缀约定一一对应）：
///
/// | 源写法 | 键 |
/// | --- | --- |
/// | `[inst.<名>]` + `name = "X"` | `("instructions", "X")` |
/// | `[form.<名>]` / `[operand.<名字>]` / `[family.<名>]` / `[family.<名>].rows` + `name`/`inst` | 同名节 |
/// | `[[lower.<名字>]]` | `("lower", "<名字>")`（v21 W6-a；旧面 `[[lower.<op>]]` + `op = "X"` 过渡期仍认 ✗） |
/// | `[reg.gpr8]` | `("reg", "gpr8")` |
/// | `[spill.GPR]` | `("spill", "GPR")` |
/// | `[meta]`/`[stack]`/`[abi]`/`[emit]`/`[types]` | `(kind, "")` |
/// | `[[lower.<模式名>]]`（树模式 ✗） | 同 `[[lower.*]]`：`("lower", "<模式名>")` |
#[derive(Debug, Default)]
pub struct DeclIndex {
    /// 展开指令的源码来源，让后续槽/角色/绑定错误仍能指回族的具体行。
    inst_origins: BTreeMap<String, String>,
    /// (kind, name) → 声明列表（>1 = 重复声明）。
    decls: BTreeMap<(String, String), Vec<Decl>>,
    /// kind → 该节全部声明（无名字节与兜底定位用）。
    sections: BTreeMap<String, Vec<Decl>>,
    /// 源文本按行缓存（块内"精准定位到具体键"用）。
    lines: Vec<String>,
}

/// 一处声明：起始位置 + 块的行范围（含节头/`[[…]]` 头到下一个头之前）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decl {
    pos: Pos,
    /// 块首行（下界）与块尾行（上界，1-based，闭区间）。
    block: (usize, usize),
}

impl DeclIndex {
    pub fn register_families(&mut self, model: &super::model::IsaModel, source: &str) {
        #[derive(serde::Deserialize)]
        struct Sources {
            #[serde(default)]
            family: BTreeMap<String, FamilySource>,
        }
        #[derive(serde::Deserialize)]
        struct FamilySource {
            asm: toml::Spanned<toml::Value>,
            rows: Vec<RowSource>,
        }
        #[derive(serde::Deserialize)]
        struct RowSource {
            inst: toml::Spanned<String>,
        }
        // 模型已解析成功；使用值跨度定位，避免引号、同行变体及字符串中的伪节头干扰。
        let Ok(sources) = toml::from_str::<Sources>(source) else {
            return;
        };
        let position = |offset: usize| {
            let before = &source[..offset];
            Pos {
                line: before.bytes().filter(|&b| b == b'\n').count() + 1,
                col: before.rsplit('\n').next().unwrap_or("").chars().count() + 1,
            }
        };
        for (index, template) in model.templates.iter().enumerate() {
            let family = template.label(index);
            let Some(origin) = sources.family.get(&family) else {
                continue;
            };
            let asm = position(origin.asm.span().start);
            let parameters = template
                .body
                .as_ref()
                .and_then(|shared| {
                    super::template_macro::MacroTemplate::compile(
                        shared,
                        &format!("[family.{family}]"),
                    )
                    .ok()
                    .map(|compiled| compiled.describe_parameters())
                })
                .unwrap_or_default();
            for (row_index, row) in template.rows.iter().enumerate() {
                let pos = origin
                    .rows
                    .get(row_index)
                    .map(|row| position(row.inst.span().start))
                    .unwrap_or(asm);
                self.decls
                    .entry(("inst".into(), row.inst.clone()))
                    .or_default()
                    .push(Decl {
                        pos,
                        block: (pos.line, pos.line),
                    });
                self.inst_origins.insert(row.inst.clone(),format!(
                    "来源：[family.{family}].rows[{row_index}] 变体 `{}`；asm 模板在 {}:{}；{parameters}",
                    row.inst, asm.line, asm.col
                ));
            }
        }
    }

    /// 扫描源文本建立索引（纯文本扫描，不依赖 TOML 解析成功）。
    pub fn build(source: &str) -> Self {
        // 先收集块（头行 + 名字行），再回填块尾：第 i 个块的尾 = 第 i+1 个块首 - 1。
        struct Raw {
            kind: String,
            name: Option<String>,
            start: usize,
        }
        let mut raw: Vec<Raw> = Vec::new();
        let mut kind: Option<String> = None;
        let lines: Vec<String> = source.lines().map(|s| s.to_string()).collect();
        let last_line = lines.len().max(1);
        for (i, line) in lines.iter().enumerate() {
            let line_no = i + 1;
            let t = line.trim_start();
            if t.starts_with('[') {
                let Some(end) = t.find(']') else { continue };
                let header = t[..=end]
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .trim();
                let (base, name) = match header.split_once('.') {
                    Some((b, n)) => (b.to_string(), Some(n.to_string())),
                    None => (header.to_string(), None),
                };
                // v21 W9：`[machine.<sub>...]` 额外按**两段 kind** 记一份（诊断前缀
                // `[machine.spill.fpr].load` / `[machine.stack].slot` 走这条）；
                // 旧的一段键（("machine", "spill.fpr")）保持不变。**额外那条后 push**——
                // 块范围 = 「下一个块首 - 1」，两条同起始 ⇒ 后一条拿到真实块尾，
                // 于是"块内精准定位到具体键"对新前缀照常生效。
                raw.push(Raw {
                    kind: base.clone(),
                    name: name.clone(),
                    start: line_no,
                });
                if base == "machine"
                    && let Some(n) = &name
                {
                    let (sub, rest) = match n.split_once('.') {
                        Some((s, r)) => (s, Some(r.to_string())),
                        None => (n.as_str(), None),
                    };
                    if matches!(sub, "spill" | "stack" | "classes" | "text") {
                        raw.push(Raw {
                            kind: format!("machine.{sub}"),
                            name: rest,
                            start: line_no,
                        });
                    }
                }
                kind = Some(base);
                continue;
            }
            let Some(k) = &kind else { continue };
            for key in ["name", "op"] {
                let needle = format!("{key} = \"");
                if let Some(rest) = t.strip_prefix(&needle)
                    && let Some(end) = rest.find('"')
                {
                    raw.push(Raw {
                        kind: k.clone(),
                        name: Some(rest[..end].to_string()),
                        start: line_no,
                    });
                    break;
                }
            }
        }
        let mut idx = Self {
            lines,
            ..Self::default()
        };
        for (i, r) in raw.iter().enumerate() {
            let end = raw
                .get(i + 1)
                .map(|n| n.start.saturating_sub(1))
                .unwrap_or(last_line);
            let col = idx
                .lines
                .get(r.start - 1)
                .map(|l| l.len() - l.trim_start().len() + 1)
                .unwrap_or(1);
            let decl = Decl {
                pos: Pos { line: r.start, col },
                block: (r.start, end),
            };
            // 节级表（按 kind 记全部出现）
            idx.sections.entry(r.kind.clone()).or_default().push(decl);
            match &r.name {
                Some(n) => {
                    idx.decls
                        .entry((r.kind.clone(), n.clone()))
                        .or_default()
                        .push(decl);
                }
                None => {
                    idx.decls
                        .entry((r.kind.clone(), String::new()))
                        .or_default()
                        .push(decl);
                }
            }
        }
        idx
    }

    fn lookup(&self, kind: &str, name: &str) -> Option<&Vec<Decl>> {
        self.decls.get(&(kind.to_string(), name.to_string()))
    }

    fn section_first(&self, kind: &str) -> Option<Decl> {
        self.sections.get(kind).and_then(|v| v.first().copied())
    }

    /// "表头即名字"的节在源码里各次出现的**行号**（升序；同名多块每块一条）。
    ///
    /// 解析期用它把 `BTreeMap`（字母序）还原成**声明序**。只认行首的 `[节.名]` /
    /// `[[节.名]]` 头——注释、字符串里的同名文本不算。旧实现用 `source.find` 全局搜
    /// 节头文本，谱里一句"见 `[[lower.X]]`"的注释排在真节之前，就会把顺序算错。
    pub fn header_lines(&self, kind: &str, name: &str) -> Vec<usize> {
        self.lookup(kind, name)
            .map(|decls| decls.iter().map(|d| d.pos.line).collect())
            .unwrap_or_default()
    }

    /// [`Self::header_lines`] 的首次出现；没有该节头时为 `usize::MAX`（排序时落到最后）。
    pub fn first_header_line(&self, kind: &str, name: &str) -> usize {
        self.header_lines(kind, name)
            .first()
            .copied()
            .unwrap_or(usize::MAX)
    }

    /// 在块内把位置精准到"出错的那一行"。
    ///
    /// 做法：从消息里抽出**被引号/花括号括起来的值**（校验器统一这么点名出错的值），
    /// 在块的行范围内找第一处出现该值的行。范围被限制在**同一处声明**内，
    /// 因此不会像旧实现那样跨文件误指（旧实现全局 `source.find`）。
    fn pinpoint(&self, decl: Decl, msg: &str) -> Pos {
        let mut p = decl.pos;
        for token in quoted_values(msg) {
            for line_no in decl.block.0..=decl.block.1 {
                let Some(text) = self.lines.get(line_no - 1) else {
                    continue;
                };
                if text.contains(&token) {
                    let col = text.len() - text.trim_start().len() + 1;
                    return Pos { line: line_no, col };
                }
            }
        }
        p.col = p.col.max(1);
        p
    }

    /// 从消息前缀约定解析出 (节, 名字)；解析不出名字时用节头位置兜底，
    /// 再在块内精准到出错的那一行（见 [`DeclIndex::pinpoint`]）。
    pub fn anchor(&self, msg: &str) -> Anchor {
        let (kind, name) = parse_prefix(msg);
        let code = section_code(kind.as_deref().unwrap_or(""));
        let (decl, other) = match (&kind, &name) {
            (Some(k), Some(n)) => match self.lookup(k, n) {
                Some(decls) => {
                    let others = decls[1..]
                        .iter()
                        .map(|d| (d.pos.line, d.pos.col))
                        .collect::<Vec<_>>();
                    (decls[0], others)
                }
                // 名字找不到（未声明的引用）⇒ 落在该节首处，仍比 1:1 有用
                None => match self.section_first(k) {
                    Some(d) => (d, Vec::new()),
                    None => (
                        Decl {
                            pos: Pos { line: 1, col: 1 },
                            block: (1, self.lines.len().max(1)),
                        },
                        Vec::new(),
                    ),
                },
            },
            (Some(k), None) => match self.section_first(k) {
                Some(d) => (d, Vec::new()),
                None => (
                    Decl {
                        pos: Pos { line: 1, col: 1 },
                        block: (1, self.lines.len().max(1)),
                    },
                    Vec::new(),
                ),
            },
            _ => (
                Decl {
                    pos: Pos { line: 1, col: 1 },
                    block: (1, self.lines.len().max(1)),
                },
                Vec::new(),
            ),
        };
        let pos = self.pinpoint(decl, msg);
        Anchor {
            code,
            line: pos.line,
            col: pos.col,
            other_decls: other,
        }
    }
}

/// **"你是不是想写"**：在候选里找与 `needle` 最接近的名字；没有近候选返回 `None`。
///
/// 与未知键建议（`schema::unknown_key_hint`）同一判据（编辑距离 ≤ 2），用在
/// **名字不是 TOML 键**的跨节引用上——`form = "R_TYPO"`、`[[lower.*]].insts` 行首的指令名、
/// 槽名、`[enum.<表名>]` 的表名、物理寄存器名……这些拼错时 serde 帮不上忙，原文只有一句
/// "未声明"，作者得自己翻谱找正确拼写。
///
/// 比较前先归一（忽略大小写与 `_`/`-`）：引用名在谱里是 PascalCase（`ADD_RM_R`），
/// 写成 `add_rm_r` 只是大小写/下划线不同也该被认出来。**单字符名不给建议**
/// （任何单字符名互相距离都是 1，建议纯属噪音）；距离必须小于名字长度
/// （`ab` → `ax` 可以，`ab` → `abcd` 这种"多一半"的不算拼错）。
pub(crate) fn closest<'a>(
    needle: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let key = normalize_name(needle);
    if key.is_empty() {
        return None;
    }
    candidates
        .into_iter()
        .map(|c| (c, crate::schema::edit_distance(&key, &normalize_name(c))))
        .filter(|(_, d)| *d <= 2 && *d < key.len())
        // 距离相同取先出现的候选：结果只取决于候选的声明序，确定。
        .min_by_key(|(_, d)| *d)
        .map(|(c, _)| c)
}

/// [`closest`] 的消息后缀：`（最接近：'X'？）`；没有近候选时是空串（原文照旧）。
pub(crate) fn hint<'a>(needle: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    closest(needle, candidates).map_or_else(String::new, |c| format!("（最接近：'{c}'？）"))
}

fn normalize_name(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// 抽出消息里"被引号/花括号括起来的值"——校验器点名出错值时统一这么写。
///
/// 支持 `'x'`、`"x"`、`` `x` ``、`{x}`、`@x`（伪指令）。返回按长度降序（先试更具体的）。
fn quoted_values(msg: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let bytes = msg.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i] as char;
        let close = match c {
            '\'' => Some('\''),
            '"' => Some('"'),
            '`' => Some('`'),
            '{' => Some('}'),
            _ => None,
        };
        if let Some(close) = close
            && let Some(rel) = msg[i + 1..].find(close)
        {
            let val = &msg[i + 1..i + 1 + rel];
            if !val.is_empty() {
                out.push(val.to_string());
            }
            i = i + 1 + rel + 1;
            continue;
        }
        i += 1;
    }
    // `@伪指令`（无引号）也可能是出错的值
    for tok in msg.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('@') {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                out.push(format!("@{name}"));
            }
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v.len()));
    out.dedup();
    out
}

/// 解析消息前缀 → (节, 可选名字)。
fn parse_prefix(msg: &str) -> (Option<String>, Option<String>) {
    // `[operand.<名字>] #3 ('gprx'): …`
    if let Some(rest) = msg.strip_prefix("[operand.")
        && let Some(open) = rest.find("('")
        && let Some(close) = rest[open + 2..].find("')")
    {
        return (
            Some("operand_slots".into()),
            Some(rest[open + 2..open + 2 + close].to_string()),
        );
    }
    let (body, bracket_len) = if let Some(b) = msg.strip_prefix("[[") {
        (b, 2)
    } else if let Some(b) = msg.strip_prefix('[') {
        (b, 1)
    } else {
        return (None, None);
    };
    let _ = bracket_len;
    let Some(end) = body.find(']') else {
        return (None, None);
    };
    let head = &body[..end];
    match head.split_once('.') {
        // `[reg.gpr8]` / `[inst.ADD]` / `[machine.spill.GPR]`
        Some((k, n)) => {
            // v21 W9：`[machine.spill.fpr].load` 这类前缀按**两段 kind** 解析
            // （与 DeclIndex 的额外索引一致），码仍由 `section_code` 给。
            if k == "machine"
                && let Some((sub, rest)) = n.split_once('.')
                && matches!(sub, "spill" | "stack" | "classes" | "text")
            {
                return (Some(format!("machine.{sub}")), Some(rest.to_string()));
            }
            (Some(k.to_string()), Some(n.to_string()))
        }
        // `[inst.<名>] #3:` / `[meta]` / `[stack]` —— 无名节
        None => (Some(head.to_string()), None),
    }
}

/// 字节偏移 → 1-based (行, 列)（TOML 解析错误用）。
pub(crate) fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let off = offset.min(source.len());
    let before = &source[..off];
    let line = before.matches('\n').count() + 1;
    let col = before
        .rsplit('\n')
        .next()
        .map(|l| l.chars().count())
        .unwrap_or(0)
        + 1;
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"[meta]
name = "x"

[stack]
align = 16

[reg.gpr8]
names = ["A0", "A1"]

[form.RR]

[inst.ADD]
form = "RR"

[inst.ADD]

[[lower.Iadd]]
insts = ["ADD {out}, {0}, {1}"]
"#;

    #[test]
    fn index_finds_declarations_exactly() {
        let idx = DeclIndex::build(DOC);
        let a = idx.anchor("[inst.ADD]: bad");
        assert_eq!((a.line, a.col), (12, 1), "ADD 首次声明在第 12 行");
        assert_eq!(a.code, "DSL-INST");
        assert_eq!(
            a.other_decls,
            vec![(15, 1)],
            "重复声明应给出第二处位置：{a:?}"
        );
        let f = idx.anchor("[form.RR]: bad");
        assert_eq!((f.line, f.col), (10, 1));
        let l = idx.anchor("[[lower.Iadd]]: bad");
        assert_eq!((l.line, l.col), (17, 1));
        let r = idx.anchor("[reg.gpr8]: bad");
        assert_eq!((r.line, r.col), (7, 1));
        let s = idx.anchor("[stack].align must be > 0");
        assert_eq!((s.line, s.col), (4, 1), "无名节落到节头而不是 1:1");
    }

    #[test]
    fn unknown_name_falls_back_to_section() {
        let idx = DeclIndex::build(DOC);
        let a = idx.anchor("[inst.NOPE]: bad");
        assert_eq!(
            (a.line, a.col),
            (12, 1),
            "未声明的名字落回 [inst.<名字>] 首处"
        );
        let z = idx.anchor("完全没有前缀的消息");
        assert_eq!((z.line, z.col), (1, 1));
    }

    #[test]
    fn encoding_section_gets_its_own_code() {
        let doc = "[meta]\nname = \"x\"\n[encoding]\nkind = \"fixed\"\nwidths = [16]\n";
        let idx = DeclIndex::build(doc);
        let a = idx.anchor("[encoding].widths 只适用于 kind = \"mixed\"");
        assert_eq!(a.code, "DSL-ENCODING");
        assert_eq!((a.line, a.col), (3, 1), "无名节落到 [encoding] 节头");
    }

    #[test]
    fn diags_render_multi_line_and_cap() {
        let idx = DeclIndex::build(DOC);
        let mut d = Diags::new();
        d.push_anchored(&idx, "[inst.ADD]: 第一条");
        d.push_anchored(&idx, "[[lower.Iadd]]: 第二条");
        let text = d.render(std::path::Path::new("/tmp/x.toml"));
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("/tmp/x.toml:12:1: DSL-INST: [inst.ADD]: 第一条"),
            "{text}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("注：同名声明也出现在 15:1")),
            "{text}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("DSL-LOWER: [[lower.Iadd]]: 第二条")),
            "{text}"
        );
        for i in 0..(MAX_DIAGS + 5) {
            d.push("DSL-OTHER", 1, 1, format!("x{i}"));
        }
        let text = d.render(std::path::Path::new("p"));
        // 共 2 + (MAX_DIAGS + 5) 次 push ⇒ 保留 MAX_DIAGS 条，其余计入 dropped。
        assert_eq!(d.len(), MAX_DIAGS);
        assert_eq!(d.dropped(), 2 + 5);
        assert!(text.contains("另有 7 条错误未列出"), "{text}");
    }

    /// 节头只认行首的 `[节.名]`：注释里的伪节头不占号、同名多块按出现序各给一条。
    #[test]
    fn header_lines_follow_real_headers_in_order() {
        let idx = DeclIndex::build(
            "# [[lower.A]]\n[[lower.B]]\n[[lower.A]]\n[inst.X]\n  # [inst.Y]\n[inst.Y]\n[inst.A]\n",
        );
        assert_eq!(idx.header_lines("lower", "A"), [3]);
        assert_eq!(idx.header_lines("lower", "B"), [2]);
        assert_eq!(idx.header_lines("inst", "Y"), [6]);
        assert_eq!(
            idx.header_lines("inst", "A"),
            [7],
            "`[inst.A]` 不被 `[[lower.A]]` 顶替"
        );
        assert!(idx.header_lines("inst", " Nope").is_empty());
        assert_eq!(
            idx.first_header_line("pred", "p"),
            usize::MAX,
            "没有的节头落到最后"
        );
    }

    /// 跨节引用名的"最接近"：忽略大小写与 `_`/`-`；单字符名与"多一半"的名字不给建议。
    #[test]
    fn closest_suggests_only_real_near_misses() {
        let names = ["ADD", "ADD_RM_R", "SUB_RM_R", "gpr64", "fpr64", "imm12"];
        assert_eq!(closest("add_rm_r", names), Some("ADD_RM_R"));
        assert_eq!(closest("ADD-RM-R", names), Some("ADD_RM_R"));
        assert_eq!(closest("ADB", names), Some("ADD"));
        assert_eq!(closest("gpr62", names), Some("gpr64"));
        assert_eq!(closest("gprx", ["gpr64"]), Some("gpr64"));
        // 距离相同（都是 2）取先出现的候选 ⇒ 结果只取决于声明序。
        assert_eq!(closest("gprx", ["gpr64", "gpr32"]), Some("gpr64"));
        assert_eq!(closest("gprx", ["gpr32", "gpr64"]), Some("gpr32"));
        // 不给建议：没有近候选、单字符名、距离不小于名字长度、空串。
        assert_eq!(closest("MOV", names), None);
        assert_eq!(closest("x", ["g", "i"]), None);
        assert_eq!(closest("x", ["X"]), Some("X"), "只差大小写仍算同一个名字");
        assert_eq!(closest("ab", ["abcd"]), None);
        assert_eq!(closest("", ["a"]), None);
        assert_eq!(hint("MOV", names), "", "没有近候选时原文照旧");
        assert_eq!(hint("ADB", names), "（最接近：'ADD'？）");
    }
}
