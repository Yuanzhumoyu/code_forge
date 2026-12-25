//! `schema` — ISA-DSL TOML 的 **JSON Schema**（v18 S7c，手写发射器）。
//!
//! 为什么手写：方案 §10.4 明确"不新增依赖"（不引 `schemars`）。手写的代价是**可能与
//! 模型漂移**，因此配一条三方守卫
//! （`crates/frontend/forge-isa-dsl/tests/schema_guard.rs`）：
//!
//! 1. **模型 ↔ schema**：本文件的键清单逐节与 `dsl/model.rs` 的结构体 `pub` 字段
//!    对照（`#[serde(skip)]` 的内部字段不入 schema，且必须在守卫里显式列出）；
//! 2. **schema ↔ 文档**：schema 里用户可见的键必须在
//!    `docs/reference/isa-dsl.md` 里出现过（未逐键列出的进 `DOCS_PENDING` 白名单，
//!    条目一旦被文档覆盖就必须删除——只减不增）。
//!
//! 用法：`forge-isa schema` 打印；ISA 谱顶部写 `#:schema <路径>` 让编辑器
//! （Taplo 等）自动补全（TOML 注释约定）。

/// 一节的 schema 描述。
pub struct Section {
    /// TOML 路径（人读/文档用；`<name>` 表示键名可变）。
    pub path: &'static str,
    /// 与 `dsl/model.rs` 里哪个结构体对照（空 = 自由形态，不走模型对照）。
    pub model: &'static str,
    /// 必填键。
    pub required: &'static [&'static str],
    /// 可选键。
    pub optional: &'static [&'static str],
    /// **serde flatten** 进来的键（TOML 里与本节的键同级）。
    pub flatten: &'static [&'static str],
    /// 允许本节出现未列出的键（自由表：`[types]`/`fields`/模板 `body`/`rows`…）。
    pub additional: bool,
    /// 给编辑器看的一句话说明。
    pub doc: &'static str,
}

/// v23 破坏性移除所有平铺编码键：变长编码统一通过 `segments = [...]` 声明。
const ENC_KEYS: &[&str] = &[];

/// 指令与族共享同一套属性键，宏参数分类也使用这里，避免三份清单漂移。
const INST_OPTIONAL: &[&str] = &[
    "form",
    "opcode",
    "match",
    "fields",
    "segments",
    // 操作数与绑定只写在 asm 的 `{名字:槽[:角色][@字段][#序号]}` 中；
    // `ops` / `bind` 仅为内部载体，TOML 不接受这两个键。
    "when",
    "effect",
    "requires",
    "roles",
    "data_width",
    "word_size",
    "clobbers",
    "reloc",
    "label_sequence",
    "width",
    "only_variants",
    "fields_variant",
    "doc",
    // TOML 键是 `ref`（模型字段名 `reference` + `#[serde(rename = "group")]`）。
    // 守卫按 `#[serde(rename = …)]` 取键名，所以这里必须写 **用户在 TOML 里
    // 实际写的那个键**——写字段名会让编辑器对每一行 `group = …` 报未知键
    // （2026-09-21 实测：`isa/x86.toml` 的 35 处 `ref` 全部被 Taplo 标红）。
    "group",
    "tied",
    "flags",
];

pub(crate) fn is_instruction_key(key: &str) -> bool {
    key == "asm" || INST_OPTIONAL.contains(&key) || ENC_KEYS.contains(&key)
}

/// 各节自己的**带单位的键**：`(节路径, 键, 单位, 易错点)`。
///
/// 宽度类键几乎全是"位"，少数是"字节"，而其中几个**从名字看不出来**
/// （`[asm.reloc.<名>].width` 是字节、`[inst.<名字>].width` 是位）。这张表同时喂两处：
/// schema 的键描述（编辑器悬停可见）与 `markdown_units()` 生成的文档「单位速查表」——
/// 同源，不会各说各话。`is_inst_key_unit` 之前先按节精确匹配，不按名字全局套。
pub const KEY_UNITS: &[(&str, &str, &str, &str)] = &[
    ("[meta]", "mode", "位", ""),
    (
        "[meta]",
        "vector_tiers",
        "字节",
        "全谱唯一用**字节**的宽度档位键",
    ),
    ("[encoding]", "bits", "位", ""),
    ("[encoding]", "widths", "位", "列表各元素"),
    ("[encoding]", "max_len", "字节", "prefix_scan 的最长指令"),
    ("[encoding]", "default_opsize", "位", "生成代码里换算成字节"),
    (
        "[encoding]",
        "parcel_bits",
        "位",
        "混合宽分片单元位宽（如 Thumb-2 为 16）",
    ),
    ("[codec.<名字>]", "bits", "位", "编解码器编码后的位宽"),
    ("[reg.<name>.storage]", "offset", "位", "值最低有效位的位置"),
    ("[reg.<name>.storage]", "write", "位", "半开区间"),
    ("[machine.stack]", "slot", "位", "解析期 ÷8 成字节"),
    ("[machine.stack]", "align", "位", "解析期 ÷8 成字节"),
    ("[machine]", "byref_bytes", "字节", ""),
    ("[machine.asm.<类名>]", "max_bits", "位", ""),
    ("[machine.frame]", "call_push_bytes", "字节", ""),
    (
        "[machine.frame.unwind]",
        "return_bytes",
        "字节",
        "与宿主指针宽度无关",
    ),
    (
        "[machine.frame.unwind]",
        "cfa_offset",
        "字节",
        "有符号：入口 SP 到 CFA 的距离",
    ),
    (
        "[machine.frame.unwind.registers.<类>]",
        "register_bytes",
        "字节",
        "",
    ),
    (
        "[machine.frame.stack_probe]",
        "threshold",
        "字节",
        "下降深度；名字不带单位，别当位",
    ),
    (
        "[machine.frame.stack_probe.call]",
        "stack_align",
        "字节",
        "契约 SP % stack_align == stack_residue",
    ),
    (
        "[machine.frame.stack_probe.call]",
        "stack_residue",
        "字节",
        "",
    ),
    (
        "[machine.spill.<模板名>]",
        "bytes",
        "字节",
        "显式槽宽，覆盖类宽",
    ),
    (
        "[machine.spill.<模板名>]",
        "align",
        "字节",
        "最低地址对齐；`[machine.stack].align` 是位",
    ),
    (
        "[asm.reloc.<名>]",
        "width",
        "字节",
        "补丁宽度；指令上的 `width` 是位",
    ),
    (
        "[asm.reloc.<名>]",
        "page_bits",
        "位",
        "页粒度；0 = 字节基准",
    ),
    ("[operand.<名字>]", "bits", "位", ""),
    (
        "[operand.<名字>]",
        "unit",
        "字节",
        "2 的幂；分支偏移的字节单位",
    ),
];

const INST_KEY_UNITS: &[(&str, &str, &str)] = &[
    ("width", "位", "指令字长"),
    ("data_width", "位", "数据宽度"),
    ("word_size", "位", "降级重载的分派宽度"),
];

/// 键的 `(单位, 易错点)`；没有单位的键返回 `None`。
pub fn key_unit(path: &str, key: &str) -> Option<(&'static str, &'static str)> {
    if let Some((_, _, unit, note)) = KEY_UNITS
        .iter()
        .find(|(p, k, _, _)| *p == path && *k == key)
    {
        return Some((unit, note));
    }
    if matches!(path, "[form.<名字>]" | "[inst.<名字>]" | "[family.<名>]")
        && let Some((_, unit, note)) = INST_KEY_UNITS.iter().find(|(k, _, _)| *k == key)
    {
        return Some((unit, note));
    }
    None
}

/// schema 里一个键的描述：`节.键` + 后缀 + 单位（有则附上，编辑器悬停可见）。
fn key_description(s: &Section, key: &str, suffix: &str) -> String {
    let mut out = format!("{}.{}{suffix}", s.path, key);
    if let Some((unit, note)) = key_unit(s.path, key) {
        out.push_str(&format!("（单位：{unit}"));
        if !note.is_empty() {
            out.push_str(&format!("——{note}"));
        }
        out.push('）');
    }
    out
}

/// 现行 ISA-DSL 语法版本：`[meta].dsl` 的对照基准，schema 标题也从它来（两处不会漂移）。
pub const DSL_VERSION: u32 = 23;

/// `[meta].dsl` 的取值：`v` + 版本号（如 `"v22"`）；别的写法返回 `None`。
pub fn parse_dsl_version(declared: &str) -> Option<u32> {
    let digits = declared.strip_prefix('v')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// 全部节（含嵌套子表）。守卫按 `model` 字段与模型结构体逐键对照。
pub const SECTIONS: &[Section] = &[
    Section {
        path: "<root>",
        model: "IsaModel",
        required: &["meta"],
        optional: &[
            "include",
            "override",
            "encoding",
            "reg",
            "conventions",
            "operand",
            "codec",
            "placeholder",
            "enum",
            "form",
            "inst",
            "family",
            "lower",
            "asm",
            "pred",
            "machine",
            "vectors",
        ],
        flatten: &[],
        additional: false,
        doc: "ISA 谱根（`include`/`[[override]]` 为多文件组合键，由 loader 合并后才进模型）",
    },
    Section {
        path: "[meta]",
        model: "Meta",
        required: &["name"],
        optional: &[
            "version",
            "dsl",
            "variants",
            "variant_defaults",
            "endian",
            "mode",
            "case_insensitive_regs",
            "comment_char",
            "label_suffix",
            "mnemonic_case",
            "imm_prefix",
            "directive_prefix",
            "vector_tiers",
        ],
        flatten: &[],
        additional: false,
        doc: "元信息 + 文本约定（宽度只在 [reg.<名>] 表头里，见 [machine] 的类指针键）",
    },
    Section {
        path: "[encoding]",
        model: "Encoding",
        required: &["kind"],
        optional: &[
            "bits",
            "widths",
            "max_len",
            "default_opsize",
            "bit_order",
            "inst_endian",
            "parcel_bits",
            "bundle_slots",
        ],
        flatten: &[],
        additional: false,
        doc: "指令宽度与位序：fixed | mixed | prefix_scan；支持 bit_order（lsb0/msb0）、inst_endian、parcel_bits 与 bundle_slots",
    },
    Section {
        path: "[reg.<name>]",
        model: "RegGroup",
        required: &[],
        optional: &[
            "names",
            "prefix",
            "base_index",
            "count",
            "alloc_count",
            "aliases",
            "storage",
            "views",
            "capabilities",
            "pair_of",
        ],
        flatten: &[],
        additional: false,
        doc: "寄存器组；组名的数字 = **位**宽（`gpr64` = 64 位）；aliases = { 别名 = 组内下标 }",
    },
    Section {
        path: "[reg.<name>.storage]",
        model: "RegisterStorage",
        required: &["file"],
        optional: &["index", "offset", "write"],
        flatten: &[],
        additional: false,
        doc: "物理资源文件、起始资源号、值位偏移与写入位区间；独立于编码号",
    },
    Section {
        path: "[machine.stack]",
        model: "MachineStack",
        required: &[],
        optional: &["slot", "align"],
        flatten: &[],
        additional: false,
        doc: "栈槽单位/对齐（从 `[stack]` 迁入，**单位是位**，解析期 ÷8；固定保存义务由 machine.frame.saved 提供）",
    },
    Section {
        path: "[machine.classes]",
        model: "",
        required: &[],
        optional: &[],
        flatten: &[],
        additional: true,
        doc: "类型 → 寄存器组名（或 \"unsupported\"）的显式映射（从 `[types]` 迁入）；键 = 类型名",
    },
    Section {
        path: "[conventions.modrm]",
        model: "ModrmConvention",
        required: &[],
        optional: &["reg_field", "rm_field", "force_disp_base"],
        flatten: &[],
        additional: false,
        doc: "ModRM 约定（表存在即启用）：reg/rm 位域名 + 强制位移的 base 寄存器号",
    },
    // v21 W3b 起 `[conventions.cond]` / `[conventions.bitsets.<table>]` /
    // `[conventions.imm_names.<table>]` 三节**不再接受**（写它们报未知键）：条件码表、
    // 位集合表、命名立即数表统一写在 `[enum.<表名>]`（本表下方，由
    // `enum_decl::lower_enum_layer` 降级进 `Conventions` 的内部字段）。这里不再列出——
    // 列了等于让编辑器**建议一种会被解析器拒绝的写法**。
    Section {
        path: "[[conventions.prefix_scan]]",
        model: "PrefixScanEntry",
        required: &[],
        optional: &["byte", "range", "effects"],
        flatten: &[],
        additional: false,
        doc: "变长前缀扫描表（缺省为空）",
    },
    Section {
        path: "[conventions.mem]",
        model: "MemTemplate",
        required: &["templates"],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "内存操作数文本模板列表（第 0 条 = 渲染形态，其余解析专用备选；占位符 base/index/scale/disp/size）",
    },
    Section {
        // v21 W3b：命名取值表（键名即表名）——`[enum.<表名>]`。
        path: "[enum.<表名>]",
        model: "EnumDecl",
        required: &[],
        optional: &["kind"],
        // 条目表是 `#[serde(flatten)]` 的自由表（名字 → 值/`{ code, ir }`），键名任意。
        // `entries` 是**内部字段名而不是 TOML 键**（条目名才是键）：守卫靠它核对模型，
        // 发射器靠 `additional = true` 认出"自由条目表"、不把它当成键写出去
        // （见 `is_free_entry_table`）。
        flatten: &["entries"],
        additional: true,
        doc: "命名取值表：kind = value（名字 = 值；带 `ir` 的那张是条件码表）| bits（名字拼接、按位或）",
    },
    Section {
        // v28 M1：占位符定义是**表**（键名即 token 名）——`[placeholder.<名字>]`。
        path: "[placeholder.<名字>]",
        model: "PlaceholderDecl",
        required: &["expr"],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "占位符表达式（v28 M1）：`{名字}` 在生成期求值，引用固定原语/函数",
    },
    Section {
        path: "[codec.<名字>]",
        model: "CodecDecl",
        required: &["bits", "encode", "decode"],
        optional: &["guard", "decode_guard", "sample"],
        flatten: &[],
        additional: false,
        doc: "声明式可逆操作数编解码器：以位运算表达式表达非线性立即数/掩码编码",
    },
    Section {
        // v21 W3：操作数声明是**表**（键名即槽名）——`[operand.<名字>]`。
        path: "[operand.<名字>]",
        model: "OperandDecl",
        required: &["kind"],
        optional: &[
            "bits",
            "signed",
            "range",
            "unit",
            "value",
            "literal",
            "enum",
            "suffix",
            "symbol",
            "byte",
            "registers",
            "text",
            "size_words",
            "encode",
            "fields",
            "roles",
            "class",
            "cond_bank",
            "codec",
        ],
        flatten: &[],
        additional: false,
        doc: "操作数槽：kind = reg | imm | mem | label | cond",
    },
    Section {
        path: "[form.<名字>]",
        model: "Form",
        required: &[],
        optional: &["fields", "segments", "doc"],
        // Form 的编码键是 `#[serde(flatten)]` 的 EncKeys：TOML 里与本节的键同级。
        flatten: ENC_KEYS,
        additional: false,
        doc: "编码形式：可选的键预设（指令可逐键覆盖）；**表头即形式名**（不写 `name`）",
    },
    Section {
        path: "[inst.<名字>]",
        model: "Instruction",
        required: &["asm"],
        optional: INST_OPTIONAL,
        // 编码键是 `#[serde(flatten)]` 的 EncKeys：直接在指令上写（不写 `enc = {...}`）。
        flatten: ENC_KEYS,
        additional: false,
        doc: "指令（**表头即指令名**，不写 `name`）：编码键可与 form 预设混用（指令优先）；width = 指令字长（位），data_width = 数据宽度（位，搬运族派生的唯一人写数据）",
    },
    Section {
        path: "[family.<名>]",
        model: "FamilyDecl",
        required: &["asm", "rows"],
        optional: INST_OPTIONAL,
        flatten: ENC_KEYS,
        additional: false,
        doc: "指令族：asm 是共享宏，rows 每行一条变体；${参数}、${参数=默认值} 与 ${inst.lower} 按行展开，其他公共属性直接声明，行内不覆盖 asm。",
    },
    Section {
        path: "[asm.reloc.<名>]",
        model: "RelocBody",
        required: &["semantics", "operand"],
        optional: &[
            "addend",
            "via",
            "width",
            "fixup",
            "pc_relative",
            "page_bits",
        ],
        flatten: &[],
        additional: false,
        doc: "重定位（**表头即重定位名**）：地址或TLS位置语义；GOT槽的pc_relative显式选择寻址基准，普通相对地址的page_bits指定两端地址对齐粒度；operand绑定字段，via只投影已计算的数学值",
    },
    Section {
        path: "label_sequence（内联子表）",
        model: "LabelSequence",
        required: &["insts"],
        optional: &["labels"],
        flatten: &[],
        additional: false,
        doc: "条件分支的长形式；局部标签指向子指令边界，按完整布局单调松弛",
    },
    Section {
        path: "[pred.<名字>]",
        model: "DeriveDef",
        required: &["expr"],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "命名谓词（**表头即属性名**，不写 `name`）",
    },
    Section {
        path: "[asm.pseudo.<名>]",
        model: "PseudoBody",
        required: &["asm", "emit"],
        optional: &["only_variants"],
        flatten: &[],
        additional: false,
        doc: "汇编器伪指令（**表头即名字**）：文本级多指令展开，分派按 `asm` 的前导字面，`{名字}` 就是 `emit` 用的参数",
    },
    Section {
        path: "[asm.immfn.<名>]",
        model: "ImmFnBody",
        required: &["texts", "expr"],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "立即数修饰（**表头即修饰名**）：`texts` = 同一语义的等价写法列表（`{0}` 是内层表达式），`expr` = 值语义（`{0}` 是内层值）",
    },
    Section {
        path: "[lower.<名字>]",
        model: "LowerDecl",
        required: &["insts"],
        optional: &[
            "match",
            "when",
            "vary",
            "dispatch",
            "temps",
            "priority",
            "only_variants",
            "fixed_sequence",
        ],
        flatten: &[],
        additional: false,
        doc: "选择层（**表头即名字、同名可多块**）。一块是哪一种按序判定：① 名字是终结 op（Jmp/Br/BrCmp/Switch/Unreachable/Invoke）⇒ 终结序列，接受 insts 与可选 when/priority（Jmp/Br 用 {true}/{false}/{target}；BrCmp 另用 {lhs}/{rhs}/{cc}/{cc_inv}；Br/BrCmp 的 when 属性：cond/rs1_width/rs2_width/cmp_width/iconst，按 priority 降、谓词叶子数降、声明序裁决，BrCmp 必须保留无 when 兜底；Ret 已删除，返回值由 ABI 计划与通用搬运交付）；② 写了 match ⇒ 树型匹配；③ 其余 ⇒ op 规则（名字就是 op 名）",
    },
    Section {
        path: "[machine]",
        model: "MachineSection",
        required: &[],
        optional: &[
            "fixed",
            "scratch",
            "link",
            "gpr",
            "fpr",
            "addr",
            "value_gpr",
            "value_fpr",
            "frame",
            "arg_place",
            "byref_bytes",
            "stack",
            "text",
            "classes",
            "spill",
            "int_widths",
            "int_widths_variant",
            "multiword_carry",
            "asm",
        ],
        flatten: &[],
        additional: false,
        doc: "机器事实：固定用途寄存器、溢出 scratch、链接寄存器、寄存器类、帧机制及指令能力；callee-saved 与栈对齐归 ABI 计划，固定 padding 已删除",
    },
    Section {
        path: "[machine.asm.<类名>]",
        model: "AsmRegisterClass",
        required: &["carrier", "spelling"],
        optional: &["max_bits", "registers", "modifiers"],
        flatten: &[],
        additional: false,
        doc: "汇编寄存器约束：载体、文本视图、可分配子集及目标修饰符",
    },
    Section {
        path: "[machine.frame]",
        model: "AbiFrame",
        required: &["sp"],
        optional: &[
            "unwind",
            "call_push_bytes",
            "fp",
            "layout",
            "saved",
            "alloc_neg",
            "address_scratch",
            "address_add",
            "address_sub",
            "stack_probe",
            "stack_growth",
            "delay_slot",
        ],
        flatten: &[],
        additional: false,
        doc: "帧形状：栈指针/帧指针寄存器名 + 布局模式 + 帧指针保存槽 + 栈探测（唯一位置；`[abi.frame]` 已删除）",
    },
    Section {
        path: "[machine.frame.unwind]",
        model: "FrameUnwind",
        required: &["return_register", "return_bytes", "cfa_offset", "registers"],
        optional: &["return_offset"],
        flatten: &[],
        additional: false,
        doc: "DWARF 入口规则；返回地址可位于寄存器或 CFA 相对栈槽",
    },
    Section {
        path: "[machine.frame.unwind.registers.<类>]",
        model: "UnwindRegisterGroup",
        required: &["columns", "register_bytes"],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "具名寄存器到 DWARF 列号的映射及完整列宽；无需展开状态的寄存器可省略",
    },
    Section {
        path: "[machine.frame.stack_probe]",
        model: "StackProbe",
        required: &["threshold", "setup"],
        optional: &["inline", "call"],
        flatten: &[],
        additional: false,
        doc: "完整下降深度超过 threshold 时先探测；inline 与 call 二选一。setup 物化具名寄存器、{symbol} 或含 {size} 的整数表达式；入口活值按物理位区间统一保存",
    },
    Section {
        path: "[machine.frame.stack_probe.call]",
        model: "StackProbeCall",
        required: &[
            "symbol",
            "instruction",
            "inputs",
            "clobbers",
            "stack_align",
            "stack_residue",
        ],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "辅助函数的符号、调用指令、读写寄存器及调用前 SP 同余契约；不套用普通 C ABI，指令实际写入从元数据另行合并",
    },
    Section {
        path: "[machine.text]",
        model: "EmitSection",
        required: &[],
        optional: &[
            "align_pad",
            "epilogue_label",
            "function_align",
            "loop_align",
            "align_fill",
            "align_budget",
        ],
        flatten: &[],
        additional: false,
        doc: "代码对齐填充与尾声标签（从 `[emit]` 迁入；序/尾声由生成器按约定生成，谱里不再写）",
    },
    Section {
        path: "[machine.spill.<模板名>]",
        model: "MachineSpill",
        required: &["class", "load", "store"],
        optional: &["base", "when", "offset_base", "bytes", "align"],
        flatten: &[],
        additional: false,
        doc: "溢出/回填模板（表头 = 模板名，`class` = 它服务的寄存器类；`{N}` = 寄存器序号占位符；`offset_base` = `fp`/`sp` 偏移口径；`bytes` = 显式槽宽，覆盖类宽）",
    },
    Section {
        path: "roles 的条目（内联表）",
        model: "",
        required: &["role"],
        optional: &["class"],
        flatten: &[],
        additional: false,
        doc: "`roles = [ {{ role = …, class = … }}, … ]`：语义角色声明（生成器按角色查指令，取代旧的 `*_inst` 名指针）；无宽度语义的角色全 ISA 唯一，有宽度语义的按 (角色, 位宽) 唯一",
    },
    Section {
        path: "[[vectors]]",
        model: "Vector",
        required: &[],
        optional: &["asm", "bytes", "error", "partial", "comment"],
        flatten: &[],
        additional: false,
        doc: "数据化测试向量：`{asm, bytes}` 正向 / `{asm, error}` 汇编错误 / `{bytes, error = \"DECODE\", partial}` 解码错误 / `{bytes}` 解码正向",
    },
    // ── 嵌套子表（TOML 内联或子节）──
    Section {
        path: "enc / vex / evex / modrm（内联子表）",
        model: "ModrmMap",
        required: &[],
        optional: &["reg", "rm"],
        flatten: &[],
        additional: false,
        doc: "`modrm = { reg = <名|整数>, rm = <名|\"[base]\"> }`",
    },
    Section {
        path: "segments 的条目（内联表）",
        model: "SegmentDecl",
        required: &["kind"],
        optional: &[
            "fields",
            "bytes",
            "value",
            "width",
            "mode",
            "reg",
            "rm",
            "map",
            "pp",
            "w",
            "l",
            "b",
            "z",
            "disp_scale",
        ],
        flatten: &[],
        additional: false,
        doc: "`segments = [ {{ kind = …, … }}, … ]`：指令流里的一段（段序即发射序）；`kind` 是闭集（prefix/escape/rex/opcode/opcode_reg/modrm/vex/evex/…），VEX/EVEX 段的头字段（map/pp/w/l/b/z/disp_scale）就写在这里",
    },
    Section {
        path: "vex / evex（内联子表）",
        model: "VexSpec",
        required: &[],
        optional: &["map", "pp", "w", "l", "b", "z", "disp_scale"],
        flatten: &[],
        additional: false,
        doc: "VEX/EVEX 结构键（map/pp/w/l + AVX-512 的 b/z/disp_scale）",
    },
    Section {
        path: "[[override]]",
        model: "OverrideDef",
        required: &["key", "value"],
        optional: &[],
        flatten: &[],
        additional: false,
        doc: "多文件组合：显式覆盖被包含文件里的键（点分路径 + 新值；由 loader 消费）",
    },
];

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_arr(items: &[&str]) -> String {
    let body: Vec<String> = items.iter().map(|s| json_str(s)).collect();
    format!("[{}]", body.join(","))
}

/// 节的描述文本。
///
/// `[[conventions.prefix_scan]]` 的**效果清单**从 `PrefixEffect::NAMES` 现取：效果名是
/// **闭集**，取值域的唯一来源是那个枚举（解析、诊断、schema 共用一份）——在 schema 的
/// 描述里再抄一遍名字，加一个效果就会漏一处。
fn section_doc(s: &Section) -> String {
    if s.path == "[[conventions.prefix_scan]]" {
        let names: Vec<String> = crate::dsl::model::PrefixEffect::NAMES
            .iter()
            .map(|n| format!("`{n}`"))
            .collect();
        return format!("{}；效果清单 = {}", s.doc, names.join(" "));
    }
    s.doc.to_string()
}

/// 自由条目表：`additional = true` **且**带 `flatten` 的节（目前只有 `[enum.<表名>]`）。
///
/// 这种节的 `flatten` 字段是"名字 → 条目"的摊平表，**不是 TOML 键**——条目名才是键。
/// 所以三个发射点（JSON Schema 的 properties、文档键速查表的 `†` 列、未知键的候选）
/// 都不能把它当普通键列出去：列了等于广告一个不存在的 `entries` 键，还会让编辑器对
/// `entries` 给出"编码键，可与 form 预设混用"这种驴唇不对马嘴的说明。
fn is_free_entry_table(s: &Section) -> bool {
    s.additional && !s.flatten.is_empty()
}

/// 自由条目表的**条目键**（条目写成内联表 `名字 = { … }` 时允许的键）。
///
/// 未知键多半出在条目里（`e = { codee = 4 }`），候选给条目键才对得上；表头自己的键
/// （`kind`）由调用方并入。
fn free_entry_keys(s: &Section) -> &'static [&'static str] {
    match s.model {
        "EnumDecl" => &["code", "ir"],
        _ => &[],
    }
}

/// `[enum.<表名>]` 的条目形态（JSON Schema）：`名字 = <整数>` 简写，或
/// `名字 = { code, ir }` 完整写法（两者都可选，缺 `code` 由校验期按表的类别点名）。
const ENUM_ENTRY_SCHEMA: &str = concat!(
    r#"{"oneOf":[{"type":"integer"},"#,
    r#"{"type":"object","additionalProperties":false,"#,
    r#""properties":{"code":{"type":"integer"},"ir":{"type":"string"}}}]}"#
);

/// 闭集根表（`conventions` / `asm`）的 schema：`properties` = 以 `key.` 开头的各节，
/// 按路径第二段分派，`additionalProperties: false`（其余子键 ⇒ 解析期也是未知键）。
///
/// 为什么不再标 `free`：`free` 等于告诉编辑器"这张表里写什么都行"，于是
/// `[conventions.cond]` 这类早已不再接受的节在编辑器里**不报错**，要等到解析期才失败。
fn closed_root(key: &str, doc: &str) -> String {
    let mut props: Vec<String> = Vec::new();
    for (i, s) in SECTIONS.iter().enumerate() {
        // 内联子表节的路径带中文括号 / ` / `，不是 TOML 路径，`key.` 前缀自然不会命中。
        let inner = s
            .path
            .trim_start_matches("[[")
            .trim_start_matches('[')
            .trim_end_matches("]]")
            .trim_end_matches(']');
        let Some(rest) = inner.strip_prefix(&format!("{key}.")) else {
            continue;
        };
        let (name, tail) = rest.split_once('.').unwrap_or((rest, ""));
        let reference = format!("{{\"$ref\":\"#/$defs/section{i}\"}}");
        let is_array = s.path.starts_with("[[");
        let prop = if name.starts_with('<') || !tail.is_empty() {
            // 表头即名字的表（`asm.pseudo.<名>`）：任意键 → 该节。
            format!("{{\"type\":\"object\",\"additionalProperties\":{reference}}}")
        } else if is_array {
            format!("{{\"type\":\"array\",\"items\":{reference}}}")
        } else {
            reference
        };
        props.push(format!("{}:{prop}", json_str(name)));
    }
    format!(
        "{{\"description\":{},\"type\":\"object\",\"properties\":{{{}}},\"additionalProperties\":false}}",
        json_str(doc),
        props.join(",")
    )
}

/// 生成 JSON Schema（draft 2020-12）文本。
/// **未知键建议**（v22）：serde 只说 ``unknown field `xx` ``，不说它在哪一节、更像哪个键。
/// 这里从错误文本取出键名，按出错行找到所属表头，再用本节的键集合给出候选。
///
/// 判据：**编辑距离 ≤ 2** 的最近键 ⇒ 明确给出"你是不是想写 `yy`"；没有近的就列出本节合法键
/// （截断，至少让作者知道这一节认哪些键）。返回 `None` = 该错误不是未知键（原样保留 serde 文本）。
pub fn unknown_key_hint(source: &str, line: usize, err_text: &str) -> Option<String> {
    let key = err_text
        .split("unknown field `")
        .nth(1)?
        .split('`')
        .next()?;
    let bare = |p: &str| p.trim_matches(['[', ']']).trim().to_string();
    // 出错行所属的表头：往上找最近一个 `[` 开头的行。
    let header = source
        .lines()
        .take(line.max(1))
        .filter(|l| l.trim_start().starts_with('['))
        .last()
        .map(|l| bare(l.trim()))?;
    let head_seg = header.split('.').next().unwrap_or("").to_string();
    // 先精确匹配节路径，再按"第一段相同 + 表名可变（`<…>`）"匹配。
    let section = SECTIONS
        .iter()
        .find(|s| bare(s.path) == header)
        .or_else(|| {
            SECTIONS
                .iter()
                .find(|s| s.path.contains('<') && bare(s.path).split('.').next() == Some(&head_seg))
        })?;
    // 候选 = 本节的键。自由条目表的 `flatten` 字段不是键（条目名才是），换成**条目键**——
    // 这种节里的未知键多半写在条目的内联表里（`e = { codee = 4 }`）。
    let mut keys: Vec<&str> = section
        .required
        .iter()
        .chain(section.optional.iter())
        .copied()
        .collect();
    if is_free_entry_table(section) {
        keys.extend_from_slice(free_entry_keys(section));
    } else {
        keys.extend_from_slice(section.flatten);
    }
    keys.sort_unstable();
    keys.dedup();
    let mut best: Option<(usize, &str)> = None;
    for k in &keys {
        let d = edit_distance(key, k);
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, *k));
        }
    }
    let mut out = match best {
        Some((d, k)) if d <= 2 => {
            format!("提示：`{header}` 里没有 `{key}`；你是不是想写 `{k}`？（编辑距离 {d}）")
        }
        _ => format!("提示：`{header}` 里没有 `{key}`。"),
    };
    let list: Vec<String> = keys.iter().take(12).map(|k| format!("`{k}`")).collect();
    out.push_str(&format!(
        "\n本节合法键（{} 个）：{}",
        keys.len(),
        list.join(" ")
    ));
    Some(out)
}

/// 经典 Levenshtein（只用于给作者提示，不参与判据）。
///
/// 两个建议点共用：这里的未知键建议，与 `diag::closest` 的跨节引用名建议
/// （`form = "…"`、`insts` 行首的指令名、槽名……这些名字不是 TOML 键，serde 帮不上忙）。
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

pub fn schema_json() -> String {
    // 每个节一个 `$defs` 条目：properties/required/additionalProperties。
    let mut defs: Vec<String> = Vec::new();
    for (i, s) in SECTIONS.iter().enumerate() {
        let mut props: Vec<String> = Vec::new();
        for k in s.required.iter().chain(s.optional.iter()) {
            if s.model == "FamilyDecl" && *k == "asm" {
                props.push(format!(
                    "{}:{{\"description\":{},\"oneOf\":[{{\"type\":\"string\",\"minLength\":1}},{{\"type\":\"array\",\"minItems\":1,\"items\":{{\"type\":\"string\",\"minLength\":1}}}}]}}",
                    json_str(k), json_str("共享 ASM 宏：${参数}、${参数=默认值}、${inst.lower}；数组表示同一变体的汇编别名")
                ));
                continue;
            }
            if s.model == "FamilyDecl" && *k == "rows" {
                props.push(format!(
                    "{}:{{\"description\":{},\"type\":\"array\",\"minItems\":1,\"items\":{{\"type\":\"object\",\"required\":[\"inst\"],\"properties\":{{\"inst\":{{\"type\":\"string\",\"pattern\":\"\\\\S\"}}}},\"not\":{{\"required\":[\"asm\"]}},\"additionalProperties\":true}}}}",
                    json_str(k), json_str("逐行变体：inst 必填且唯一，其余为指令属性或共享宏引用的参数；行内不能覆盖 asm")
                ));
                continue;
            }
            if *k == "fields" && matches!(s.model, "Form" | "Instruction") {
                props.push(format!(
                    "{}:{{\"description\":{},\"type\":\"array\",\"items\":{{\"type\":\"string\",\"pattern\":{},\"examples\":{}}}}}",
                    json_str(k),
                    json_str("紧凑字段：名字[:类型][位区间]；省略类型时推导无符号编码位宽；散射写值位段->指令位块"),
                    json_str(r"^\s*[A-Za-z_][A-Za-z0-9_]*\s*(?::\s*[A-Za-z_][A-Za-z0-9_|\s]*)?\[[^\[\]\r\n]+\](?:\s*=\s*-?(?:0[xX][0-9a-fA-F]+|0[bB][01]+|[0-9]+))?\s*$"),
                    json_arr(&["opcode[6:0]", "rd:gpr64[11:7]", "imm:i13[12:1->11:8,30:25,7,31]"]),
                ));
                continue;
            }
            if *k == "fixed_sequence" && s.model == "LowerDecl" {
                props.push(format!(
                    "{}:{}",
                    json_str(k),
                    r#"{
                    "description":"固定物理片段的半开范围与实际调用契约",
                    "type":"object","required":["range"],"additionalProperties":false,
                    "properties":{
                      "range":{"type":"array","minItems":2,"maxItems":2,
                               "items":{"type":"integer","minimum":0}},
                      "branches":{"type":"array","items":{"type":"array",
                        "minItems":2,"maxItems":2,"items":{"type":"integer","minimum":0}}},
                      "call":{"type":"object","additionalProperties":false,
                        "oneOf":[{"required":["abi"],"not":{"required":["clobbers"]}},
                                 {"required":["clobbers"],"not":{"required":["abi"]}}],
                        "properties":{"abi":{"type":"string","pattern":"\\S"},
                          "clobbers":{"type":"array","items":{"type":"string","pattern":"\\S"}}}}
                    }}"#
                ));
                continue;
            }
            if *k == "label_sequence" {
                props.push(format!(
                    "{}:{}",
                    json_str(k),
                    r#"{
                    "description":"条件分支超距时使用的完整发射序列；数字汇编保留原指令",
                    "type":"object","required":["insts"],"additionalProperties":false,
                    "properties":{
                      "insts":{"type":"array","minItems":1,
                        "items":{"type":"string","pattern":"\\S"}},
                      "labels":{"type":"object","additionalProperties":{
                        "type":"integer","minimum":0}}
                    }}"#
                ));
                continue;
            }
            if *k == "asm" && s.model == "Instruction" {
                props.push(format!(
                    "{}:{{\"description\":{}}}",
                    json_str(k),
                    json_str("汇编模板：{名字:槽[:角色][@字段][#序号]}；角色缺省为 in，内存槽自动使用内存形态"),
                ));
                continue;
            }
            props.push(format!(
                "{}:{{\"description\":{}}}",
                json_str(k),
                json_str(&key_description(s, k, ""))
            ));
        }
        for k in s.flatten {
            // 自由条目表的 `flatten` 不是键：条目形态写进 `additionalProperties`（见下）。
            if is_free_entry_table(s) {
                continue;
            }
            props.push(format!(
                "{}:{{\"description\":{}}}",
                json_str(k),
                json_str(&key_description(s, k, "（编码键，可与 form 预设混用）",))
            ));
        }
        // 自由条目表：条目名即键，条目形态交给 `additionalProperties` 描述。
        let additional = if s.model == "EnumDecl" {
            ENUM_ENTRY_SCHEMA
        } else if s.additional {
            "true"
        } else {
            "false"
        };
        defs.push(format!(
            "{}:{{\"title\":{},\"description\":{},\"type\":\"object\",\"properties\":{{{}}},\
             \"required\":{},\"additionalProperties\":{}}}",
            json_str(&format!("section{i}")),
            json_str(s.path),
            json_str(&section_doc(s)),
            props.join(","),
            json_arr(s.required),
            additional
        ));
    }
    // 根：按 TOML 顶层键把节指过去（数组节用 items 指）。
    let mut root_props: Vec<String> = Vec::new();
    let find = |path: &str| -> usize {
        SECTIONS
            .iter()
            .position(|s| s.path == path)
            .expect("schema 表自洽")
    };
    let ref_of = |i: usize| format!("{{\"$ref\":\"#/$defs/section{i}\"}}");
    let arr_of = |i: usize| format!("{{\"type\":\"array\",\"items\":{}}}", ref_of(i));
    root_props.push(format!("{}:{}", json_str("meta"), ref_of(find("[meta]"))));
    root_props.push(format!(
        "{}:{}",
        json_str("encoding"),
        ref_of(find("[encoding]"))
    ));
    root_props.push(format!(
        "{}:{{\"type\":\"object\",\"additionalProperties\":{}}}",
        json_str("reg"),
        ref_of(find("[reg.<name>]"))
    ));
    // 顶层键 → 节。四种形态：
    //   ① `named`：**"表头即名字"的表**（`[form.<名>]`/`[inst.<名>]`/`[family.<名>]`…）
    //      ⇒ `{"type":"object","additionalProperties":{"$ref":节}}`
    //      （v21 W10 起这些都不是数组了；旧版误标 array 会让编辑器对 `[form.X]` 报
    //       "is not of type array"）；
    //   ② `ref`：单表节（`[machine]`）；
    //   ③ `array`：真正的数组节（`[[vectors]]`/`[[override]]`）；
    //   ④ `closed`：**闭集根表**（`conventions`/`asm`）——子键是固定几个，其余报未知键
    //      （见 `closed_root`）；
    //   ⑤ `free`：只声明是表、键自由（`include`：由 loader 消费的路径数组）。
    for (key, path, kind) in [
        ("include", "", "free"),
        ("override", "[[override]]", "array"),
        ("conventions", "", "closed"),
        ("placeholder", "[placeholder.<名字>]", "named"),
        ("operand", "[operand.<名字>]", "named"),
        ("codec", "[codec.<名字>]", "named"),
        ("enum", "[enum.<表名>]", "named"),
        ("form", "[form.<名字>]", "named"),
        ("inst", "[inst.<名字>]", "named"),
        ("family", "[family.<名>]", "named"),
        ("lower", "[lower.<名字>]", "named"),
        ("pred", "[pred.<名字>]", "named"),
        ("asm", "", "closed"),
        ("machine", "[machine]", "ref"),
        ("vectors", "[[vectors]]", "array"),
    ] {
        match kind {
            "free" => root_props.push(format!(
                "{}:{{\"type\":\"array\",\"items\":{{\"type\":\"string\"}},\"description\":{}}}",
                json_str(key),
                json_str("多文件组合：被包含的谱文件（由 loader 合并）")
            )),
            "closed" => root_props.push(format!(
                "{}:{}",
                json_str(key),
                match key {
                    "conventions" => closed_root(
                        key,
                        "ISA 约定（子键闭集：modrm / prefix_scan / mem）；条件码表、位集合表、\
                         命名立即数表写在 `[enum.<表名>]`，立即数修饰写在 `[asm.immfn.<名>]`",
                    ),
                    _ => closed_root(
                        key,
                        "汇编器侧数据（子键闭集；表头即名字）：reloc / pseudo / immfn",
                    ),
                }
            )),
            "array" => {
                let i = find(path);
                root_props.push(format!("{}:{}", json_str(key), arr_of(i)));
            }
            "ref" => {
                let i = find(path);
                root_props.push(format!("{}:{}", json_str(key), ref_of(i)));
            }
            _ => {
                let i = find(path);
                root_props.push(format!(
                    "{}:{{\"type\":\"object\",\"additionalProperties\":{}}}",
                    json_str(key),
                    ref_of(i)
                ));
            }
        }
    }
    format!(
        "{{\n  \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n  \
         \"$id\": \"https://github.com/Yuanzhumoyu/code_forge/isa-dsl.schema.json\",\n  \
         \"title\": \"ISA-DSL v{} 谱（TOML）\",\n  \
         \"description\": \"由 forge-isa-dsl 的 schema 表发射（v18 S7c）；三方守卫见 crates/frontend/forge-isa-dsl/tests/schema_guard.rs\",\n  \
         \"type\": \"object\",\n  \"properties\": {{{}}},\n  \
         \"required\": {},\n  \
         \"$defs\": {{{}\n  }}\n}}\n",
        DSL_VERSION,
        root_props.join(",\n    "),
        json_arr(&["meta"]),
        defs.join(",\n    ")
    )
}

/// schema 的 `(节路径, 键)` 列表（守卫与 CLI 报告用）。
pub fn schema_keys() -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    for s in SECTIONS {
        for k in s
            .required
            .iter()
            .chain(s.optional.iter())
            .chain(s.flatten.iter())
        {
            out.push((s.path, *k));
        }
    }
    out
}

/// 键速查表（Markdown）：`docs/reference/isa-dsl.md` 里由守卫**逐字校验**的那一段
/// ——文档与 schema 由此机械对齐（改 schema 必须重新生成这一段）。
///
/// 两个 Markdown 细节（踩过）：说明里的 `|` 必须转义成 `\|`（否则表格串列，MD056）；
/// 编码键用 `†` 而不是 `*` 标注（`*` 会被当成强调标记，MD037）。
pub fn markdown_table() -> String {
    let mut out = String::new();
    out.push_str("| 节 | 必填 | 可选（`†` = 编码键，可直接写在指令/form 上） | 说明 |\n");
    out.push_str("| --- | --- | --- | --- |\n");
    for s in SECTIONS {
        let req = if s.required.is_empty() {
            "—".to_string()
        } else {
            s.required
                .iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut opt: Vec<String> = s.optional.iter().map(|k| format!("`{k}`")).collect();
        // `†` 只标真正的编码键；自由条目表的 `flatten` 不是 TOML 键（条目名才是），
        // 不列——列了等于广告一个不存在的 `entries` 键。
        if !is_free_entry_table(s) {
            opt.extend(s.flatten.iter().map(|k| format!("`{k}`†")));
        }
        let opt = if opt.is_empty() {
            "—".to_string()
        } else {
            opt.join(" ")
        };
        let extra = if is_free_entry_table(s) {
            "（键 = 条目名）"
        } else if s.additional {
            "（允许额外键）"
        } else {
            ""
        };
        let doc = section_doc(s).replace('|', "\\|");
        out.push_str(&format!(
            "| `{}` | {} | {} | {}{} |\n",
            s.path, req, opt, doc, extra
        ));
    }
    out
}

/// 单位速查表（Markdown）：只列**带单位**的键，按节与键的声明序。
/// `docs/reference/isa-dsl.md` 里由守卫 `docs_unit_table_matches_schema` 逐字校验——
/// 与 `markdown_table()` 同一套路：单位只有这一处事实源（`KEY_UNITS` / `INST_KEY_UNITS`）。
///
/// 说明列里的 `|` 同样要转义（MD056）。
pub fn markdown_units() -> String {
    let mut out = String::from("| 键 | 单位 | 说明 |\n| --- | --- | --- |\n");
    for s in SECTIONS {
        for k in s
            .required
            .iter()
            .chain(s.optional.iter())
            .chain(s.flatten.iter())
        {
            if is_free_entry_table(s) && s.flatten.contains(k) {
                continue;
            }
            let Some((unit, note)) = key_unit(s.path, k) else {
                continue;
            };
            // 空说明写成 `| |`（单个空格）：`|  |` 在 markdownlint 的 MD060 眼里是
            // "竖线旁多一个空格"。
            let note = note.replace('|', "\\|");
            let note = if note.is_empty() {
                note
            } else {
                format!(" {note}")
            };
            out.push_str(&format!("| `{}.{k}` | {unit} |{note} |\n", s.path));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_structurally_sane() {
        let s = schema_json();
        assert!(s.starts_with('{') && s.trim_end().ends_with('}'), "{s}");
        assert!(s.contains("\"$schema\""), "{s}");
        assert!(s.contains("\"encoding\""), "{s}");
        // 括号/引号配平：完整 JSON 合法性由 `tests/schema_guard.rs` 的校验器覆盖
        // （测试里不引 JSON 库，与"不新增依赖"一致）。
        let (mut braces, mut brackets) = (0i32, 0i32);
        let (mut in_str, mut escaped) = (false, false);
        for c in s.chars() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_str = false;
                }
                continue;
            }
            match c {
                '"' => in_str = true,
                '{' => braces += 1,
                '}' => braces -= 1,
                '[' => brackets += 1,
                ']' => brackets -= 1,
                _ => {}
            }
            assert!(
                braces >= 0 && brackets >= 0,
                "括号不配平（brace={braces} bracket={brackets}）"
            );
        }
        assert!(!in_str, "字符串未闭合");
        assert_eq!((braces, brackets), (0, 0), "括号不配平");
    }

    #[test]
    fn sections_are_self_consistent() {
        // 每个节的 required 不得同时出现在 optional 里；节路径不重复。
        let mut paths: Vec<&str> = Vec::new();
        for s in SECTIONS {
            for r in s.required {
                assert!(
                    !s.optional.contains(r),
                    "{}: `{r}` 同时在 required 与 optional",
                    s.path
                );
                assert!(!s.flatten.contains(r), "{}: `{r}` 重复", s.path);
            }
            assert!(!paths.contains(&s.path), "节路径重复：{}", s.path);
            paths.push(s.path);
        }
    }

    #[test]
    fn docs_pending_entries_are_in_schema() {
        // 文档欠账白名单已删除（S7c：文档里改为**逐字校验**的键速查表，
        // 由 tests/schema_guard.rs 与 markdown_table() 对照）。留此占位提醒：
        // 若将来需要"暂不文档化"的键，请恢复白名单并保留"只减不增"的断言。
    }

    /// 单位表不许有过期条目：每条都必须落在 schema 里**真实存在**的 `(节, 键)` 上，
    /// 并且真的被 `markdown_units()` 发出去（否则文档速查表会悄悄漏掉它）。
    #[test]
    fn unit_table_entries_all_resolve_to_real_keys() {
        let table = markdown_units();
        for (path, key, _, _) in KEY_UNITS {
            let section = SECTIONS
                .iter()
                .find(|s| s.path == *path)
                .unwrap_or_else(|| panic!("KEY_UNITS 指向不存在的节 `{path}`（键 `{key}`）"));
            assert!(
                section.required.contains(key)
                    || section.optional.contains(key)
                    || section.flatten.contains(key),
                "KEY_UNITS 的 `{path}.{key}` 不是该节的键"
            );
            assert!(
                table.contains(&format!("| `{path}.{key}` |")),
                "`{path}.{key}` 没有出现在单位速查表里"
            );
        }
        for (key, _, _) in INST_KEY_UNITS {
            assert!(
                table.contains(&format!("].{key}` |")),
                "INST_KEY_UNITS 的 `{key}` 没有出现在单位速查表里"
            );
        }
        // 同名不同单位的易错点必须在表里说清楚（这张表存在的理由）。
        assert!(table.contains("`[inst.<名字>].width` | 位"));
        assert!(table.contains("`[asm.reloc.<名>].width` | 字节"));
        assert!(table.contains("`[machine.stack].align` | 位"));
        assert!(table.contains("`[machine.spill.<模板名>].align` | 字节"));
        assert!(table.contains("`[meta].vector_tiers` | 字节"));
    }

    /// schema 的键描述带单位（编辑器悬停就能看到，不必翻文档）。
    #[test]
    fn key_descriptions_carry_units() {
        let json = schema_json();
        assert!(
            json.contains(r#""width":{"description":"[asm.reloc.<名>].width（单位：字节——补丁宽度；指令上的 `width` 是位）"}"#),
            "{json}"
        );
        assert!(
            json.contains(
                r#""data_width":{"description":"[inst.<名字>].data_width（单位：位——数据宽度）"}"#
            ),
            "{json}"
        );
    }
}
