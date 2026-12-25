//! `[inst.*]`、指令编码形态、角色、效果、`[asm.*]` 与重定位定义。
use super::*;

// ──────────────────── [inst.<名>] ────────────────────

/// 单条指令（v21 W10：TOML 面是 `[inst.<名>]`，**表头即指令名**）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instruction {
    /// 内部 Rust 标识符（Inst 变体名；与汇编助记符解耦，可含语义后缀）。
    /// **内部载体**（v21 W10）：由 `[inst.<名>]` 的表头填，TOML 里不再写 `name`。
    #[serde(skip)]
    pub name: String,
    /// 编码预设名（`[form.<名>]`）。**可省略**——省略时全部编码键由本指令的
    /// [`EncKeys`] 直接给出（组合不需要预先命名一个 form）。
    #[serde(default)]
    pub form: Option<String>,
    /// 主 opcode（值或首个 opcode 字节）。
    #[serde(default)]
    pub opcode: Option<u64>,
    /// **v21 W4.3b 指令级段**（选项 B）：不依赖 form 的指令可以直接声明**结构段**
    /// （`escape`/`prefix`/`modrm`；段内**不给字段**——opcode 值仍走上面的 `opcode` 标量，
    /// 操作数到 reg/rm 的绑定走 `bind`）。需要布局字段的场合请用 form。
    #[serde(default)]
    pub segments: Option<Vec<SegmentDecl>>,
    /// **固定字段值**（funct3/funct7/前缀字节/vex 键…），按位域名或编码键名引用。
    /// TOML 键是 `match`（v21 W2.1 改名；旧的 `fields` 键让位给"字段声明列表"）。
    #[serde(rename = "match", default)]
    pub fields: Option<BTreeMap<String, u64>>,
    /// **v21 W2 字段声明列表**（本指令自己的，补充/覆盖 form 的）。
    #[serde(rename = "fields", default)]
    pub field_decls: Option<Vec<FieldDecl>>,
    /// **操作数 → 字段名**的绑定（**内部载体**：`#[serde(skip)]`——TOML 里没有 `bind` 键了）。
    /// 由 `inline_ops` 抽取 pass 从 `asm` 里的 `{名字:槽[:角色]@字段}` 回填；变长 ISA 的方向是
    /// "字段 → 操作数"、定宽是"操作数 → 字段"（两向都由下游按 `[encoding].kind` 解读）。
    #[serde(skip)]
    pub bind: Option<BTreeMap<String, String>>,
    /// **命名操作数声明**（v15）：每项 `"名字:槽[:角色]"`，**数组序 = 编码序**
    /// （modrm reg/rm、定宽位域绑定都按这个序）。角色缺省 `in`。
    ///
    /// 声明与打印从此分离：`asm` 只用 `{名字}` **引用**操作数，不再内联声明。
    /// v14 的写法把两件事塞在一起——`asm = "add {1:[gprx:inout]}, {0:[gprx:in]}"`
    /// 里索引与打印序解耦，读者无法从**位置写法** `opsize = "s0"`（v21 W4 已删除）
    /// 看出 s0 是源还是目的
    /// （ADD_RM_R 里恰好是**源**，这正是 v14 那个 32 位截断指针 bug 的根源）。
    /// 现在写 `opsize = "dst"`（操作数名）、`"out"`（唯一 out/inout 角色）或共享 form 上的
    /// `"auto"`（第一个 Reg 操作数驱动），三种都自解释。
    ///
    /// **v22：`ops` 是内部载体**——`#[serde(skip)]`：TOML 里**没有**这个键了（写了报未知键）。
    /// 作者面写 `asm` 内联声明 `{名字:槽[:角色]}`，本字段由 `inline_ops` 抽取 pass 回填，
    /// 下游（字段绑定/报告/生成器）继续按老样子读它。
    #[serde(skip)]
    pub ops: Option<Vec<String>>,
    /// 汇编模板（完整格式）。**必填**（v17：回退自动派生，asm 就地显性编写）。
    /// 有 `ops` 时用 `{名字}` 引用；无 `ops` 时用 `{i:[槽:角色]}` 内联声明。
    pub asm: AsmList,
    /// 结构化谓词（迭代 4 定型：{ and = [...], eq = [...] }）。
    #[serde(default)]
    pub when: Option<toml::Value>,
    /// 内部指令级编码键覆盖（v23 起仅由 `segments` 降级回填，TOML 面不再接受平铺编码键）。
    #[serde(skip)]
    pub enc: EncKeys,
    /// 效果标签（缺省空 = 无声明）。驱动 `MachineInst::effects` /
    /// `is_branch` / `is_call` / `is_ret` / `is_move`（TargetMachine 集成）。
    #[serde(default)]
    pub effect: Vec<Effect>,
    /// 执行此指令需要的额外 CPU 扩展；空集表示 ISA 基线。
    /// family 共享属性同样支持，所有派生变体继承，不从指令名或位宽推断。
    #[serde(default)]
    pub requires: Vec<String>,
    /// 语义角色声明（见 [`Role`]/[`RoleDecl`]）——生成器按角色查指令，取代 `[abi]`
    /// 的 13 个 `*_inst` 名指针与 v14 的 `tags` 字符串标签。
    /// 无宽度语义的角色全 ISA 唯一；有宽度语义的角色按 **(角色, 位宽)** 唯一。
    #[serde(default)]
    pub roles: Vec<RoleDecl>,
    /// **数据宽度**（位，v20 V8）：这条指令搬多少位的值——**搬运族派生的唯一人写数据**。
    ///
    /// 写了它 = "本指令是一条 W 位的值搬运"。方向（谁进谁出）、寄存器族、立即数/内存
    /// **全部由操作数结构派生**（槽 `kind`/`class` + 槽角色 `in`/`out`/`inout`）——
    /// 因此 `gpr_mov`/`fpr_mov`/`vec_mov`/`gpr_mov_imm`/`fpr_to_gpr_mov`/
    /// `gpr_to_fpr_mov`/`wide_vec_load`/`wide_vec_store` 这些手写角色**已删除**
    /// （见 `dsl/codegen/moves.rs`）。
    ///
    /// 为什么宽度不能一起派生：**它不在操作数结构里**。x86 的 `MOVSS`/`MOVSD`
    /// 共用 `fpr16`(xmm) 槽、riscv 的 `FSGNJ_S`/`FSGNJ_D` 共用 `fpr4` 槽、
    /// aarch64 的 `FMOV_S`/`FMOV_D` 共用 `f8` 槽——槽只说明"哪个寄存器族"，
    /// 分不出 32/64。宽度是数据，不是名字的一部分（v18 S9 的教训）。
    ///
    /// 与 [`Instruction::width`]（**指令字长**，编码宽度）是两件事，别混。
    ///
    /// 约束：只能写在**纯搬运**指令上（一个目的槽 + 一个来源槽；形状不干净 ⇒ 生成期报错）。
    #[serde(default, rename = "data_width")]
    pub data_width: Option<u16>,
    /// **声明注释**（v21，2026-10-08；可选）：进生成物 `Inst` 变体的 `#[doc = …]`，
    /// 也进 `forge-isa insts`/`explain` 报告。
    ///
    /// 支持 `{}` 插值（固定小集 + 操作数派生，见 `crate::dsl::doc`）；写错占位符
    /// **报错**。继承顺序：本字段 > family `doc`（展开时已写进这里）> `[form].doc`。
    #[serde(default)]
    pub doc: Option<String>,
    /// **字宽**（v21 W5，位）：本条**指令形态**所操作的数据宽度。
    ///
    /// 与 [`Instruction::data_width`]（纯搬运专用，供搬移族派生）是**两件事**：
    /// `word_size` 的消费者是**降级重载**——一条 `[[lower.<op>]]` 规则引用的名字若解析到
    /// 多条只在 `word_size` 上不同的指令，引擎按操作数实际宽度**自动选行**，
    /// 作者不必再手写 `when = { eq = ["rs1_width", …] }`。
    #[serde(default, rename = "word_size")]
    pub word_size: Option<u16>,
    /// 指令隐式破坏的物理寄存器名（如 cqo 的 RDX、idiv 的 RAX/RDX）——regalloc
    /// 在本指令点避开（`MachineInst::clobbers`）。v23 破坏性收口自旧 `implicit_regs`。
    #[serde(default)]
    pub clobbers: Option<Vec<String>>,
    /// **重定位引用名**（`reloc`，v18 S3d）：GlobalAddr lowering 专用指令声明它用哪个
    /// `[asm.reloc.<名>]` 表项——生成器据此发 encoder reloc arm，不按指令名特判。
    /// 重定位的"语义"（absolute/pc_relative）与绑定的槽都在表里，指令只写名字。
    #[serde(default, rename = "reloc")]
    pub reloc: Option<String>,
    /// 符号标签发射的完整序列。纯汇编数值编码仍使用本指令原形；
    /// 编译发射按最终布局选择长形式，局部标签按实际子指令边界绑定。
    #[serde(default)]
    pub label_sequence: Option<LabelSequence>,
    /// **指令字长**（位，v18 S4）：`kind = "mixed"` 时逐指令给；`kind = "fixed"` 时
    /// 可省略（取 `[encoding].bits`），显式给出时必须与之一致。
    #[serde(default)]
    pub width: Option<u32>,
    /// **只在给定参数取值下存在**（v19 V5，只读投影）：参数名 → 允许取值集合。
    ///
    /// `params` 为空时**不过滤**（默认行为逐字节不变）；给了 `params` 时，本表里任一参数
    /// 的取值不在允许集合内 ⇒ 整条指令丢掉。参数名必须在 `[meta].variants` 里声明过。
    /// 判定实现只有一处：[`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
    /// 按变体分派的字段值（`fields_variant`，出路 2 第①步：纯附加、暂无读取者）。
    #[serde(default, rename = "fields_variant")]
    pub fields_variant: Option<std::collections::BTreeMap<String, VariantFieldValue>>,
    /// 展开来源（v18 S2）：由 `[family.<名>]` 展开而来时记下模板名。
    ///
    /// 不参与序列化（`serde(skip)`）；诊断据此把错误锚回**模板声明行**而不是
    /// 指向 `[inst.<名>]` 节头。
    #[serde(skip, default)]
    pub from_template: Option<Box<str>>,
    /// **族名**（`group`，v21 W5；v18 里叫 `ref`）：lowering/pattern/emit 模板行首可用它指向本指令；
    /// **多条指令共用一个族名** 即"多态引用"（按操作数签名分派）——原先的
    /// `别名清单（更早的机制）` 就是"几条指令共用同一个族名"。
    #[serde(default, rename = "group")]
    pub reference: Option<String>,
    /// 通用两地址/源目绑定约束：`(dst_operand, src_operand)` 表示寄存器分配器必须把
    /// `dst` 与 `src` 绑定到同一物理寄存器（破坏性二地址架构一等建模）。
    #[serde(default)]
    pub tied: Vec<(String, String)>,
    /// 指令对具名条件码/标志位组的读写声明（如 `flags = { defs = ["nzcv"] }`、
    /// `flags = { defs = ["cr0"], uses = ["cr0"] }`），覆盖单标志位（EFLAGS/NZCV）
    /// 与多条件码寄存器组（PowerPC CR0–CR7）。v23 破坏性替代旧 `defs_flags`/`uses_flags`。
    #[serde(default)]
    pub flags: Option<FlagsDecl>,
}

/// 指令级标志位组读写声明（`flags = { defs = [...], uses = [...] }`）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlagsDecl {
    #[serde(default)]
    pub defs: Vec<String>,
    #[serde(default)]
    pub uses: Vec<String>,
}

impl Instruction {
    /// 指令是否写入任意标志位组。
    pub fn defs_flags(&self) -> bool {
        self.flags.as_ref().is_some_and(|f| !f.defs.is_empty())
    }

    /// 指令是否读取任意标志位组。
    pub fn uses_flags(&self) -> bool {
        self.flags.as_ref().is_some_and(|f| !f.uses.is_empty())
    }
}

/// 子指令只借用原操作数及显式物理寄存器；不能隐藏新的虚拟值或调用 ABI。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelSequence {
    pub insts: Vec<String>,
    /// 局部标签名 → 子指令边界编号；序列末尾也是有效边界。
    #[serde(default)]
    pub labels: BTreeMap<String, usize>,
}

/// `[encoding]` — 指令编码宽度**三态**（v18 S4，取代 `[meta].default_inst_width` /
/// `variable_length` / `max_inst_len` / `default_opsize`）。
///
/// ```toml
/// [encoding]
/// kind = "fixed"          # fixed | mixed | prefix_scan
/// bits = 32               # fixed：字长（位，任意 ≥ 1）
/// # mixed：widths = [16, 32]（允许的字长集；指令逐条给 width，缺省取 bits）
/// # prefix_scan：max_len = 15（最长字节数；前缀扫描表在 [conventions.prefix_scan]）
/// # default_opsize = 32   # 可选：无显式 opsize 的 form 在 decode 时的 __opsize 初值
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Encoding {
    /// 三态之一。
    pub kind: EncodingKind,
    /// `fixed`：指令字长（位）；`mixed`：可选缺省字长（指令 `width` 缺省时用它）。
    #[serde(default)]
    pub bits: Option<u32>,
    /// `mixed`：允许的字长集（位；非空、> 0；解码按升序尝试）。
    #[serde(default)]
    pub widths: Vec<u32>,
    /// `prefix_scan`：最长指令字节数（缺省 15）。
    #[serde(default)]
    pub max_len: Option<u8>,
    /// 缺省 opsize（位；如 32/64）。无显式 opsize 语义的 form 在 decode 时的
    /// `__opsize` 初始值（影响 REX.W/宽度 guard 的缺省判定）。缺省 None
    /// = 现状（decode 初始 4 = 32 位）。**位**为单位；生成代码里的 `__opsize`
    /// 是**字节**（= 本值 / 8）。
    #[serde(default)]
    pub default_opsize: Option<u8>,
    /// 位编号方向：`lsb0`（默认，bit 0 = 最低有效位）或 `msb0`（PowerPC / s390x 惯例，bit 0 = 最高有效位）。
    #[serde(default)]
    pub bit_order: BitOrder,
    /// 独立于数据字节序的指令流字节序（省略时沿用 `[meta].endian`）。
    #[serde(default)]
    pub inst_endian: Option<Endian>,
    /// 指令分片单元位宽（如 Thumb-2 为 16：每个 16 位半字按 `inst_endian` 排布，高位半字在前）。
    #[serde(default)]
    pub parcel_bits: Option<u32>,
    /// VLIW 指令包槽位数（省略表示非打包标量流）。
    #[serde(default)]
    pub bundle_slots: Option<u32>,
}

/// 位域编号方向（覆盖全架构文档惯例）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitOrder {
    /// bit 0 为最低有效位（RISC-V / ARM / x86）。
    #[default]
    Lsb0,
    /// bit 0 为最高有效位（PowerPC / s390x / SPARC 文档惯例）。
    Msb0,
}

/// 指令编码的三种形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodingKind {
    /// 单一字长（riscv64/arm64 与各 demo 夹具）。
    Fixed,
    /// 混合字长（如 RVC/Thumb：16 与 32 位共存）——解码按 `widths` 升序尝试。
    Mixed,
    /// 变长 + 前缀扫描（x86：1..=15 字节，扫描表在 `[conventions.prefix_scan]`）。
    PrefixScan,
}

/// `[encoding]` 段的默认值：`kind = "fixed"` 但**不给 bits** ⇒ 定宽路径会在
/// `inst_bytes()` 处明确报错（"必须声明字宽"），因此省略整段不会被静默当成定宽 32。
impl Default for Encoding {
    fn default() -> Self {
        Self {
            kind: EncodingKind::Fixed,
            bits: None,
            widths: Vec::new(),
            max_len: None,
            default_opsize: None,
            bit_order: BitOrder::Lsb0,
            inst_endian: None,
            parcel_bits: None,
            bundle_slots: None,
        }
    }
}

/// 指令的**语义角色**（v15-S4）。
///
/// 生成器需要"某个语义位置上的指令"时按角色查表。v14 是反过来的：`[abi]` 里
/// 13 个 `*_inst` 键存指令**名字**，生成器 `unwrap_or_else(|| "MOV_RM8_R64")`
/// 兜底——共 16 处 x86 指令名硬编码，于是 x86 靠默认"恰好能跑"、非 x86 必须逐个
/// 覆盖。角色化之后：指令自己声明担任什么角色，缺角色 → 明确的 `Unsupported`，
/// 不会静默去查一个别的 ISA 的名字。`tags`（宽向量 by-ref 那几个）一并并入。
///
/// 每个角色全 ISA 唯一（validate 强制）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// 返回。
    Ret,
    /// 无条件跳转。
    Jump,
    /// 条件分支。
    Branch,
    /// 条件测试（Branch 的 test-cond 序列）。
    Test,
    /// 硬件 push（callee-saved 保存；缺则回退 `[spill.*]` store 模板）。
    Push,
    /// 硬件 pop。
    Pop,
    /// 帧分配（`sp ← sp - frame_size`；符号由 `[machine.frame].alloc_neg` 定，
    /// 因为 riscv 用 `addi sp, sp, -N`、x86 用 `sub rsp, N`）。
    FrameAlloc,
    /// 帧释放（`sp ← sp + frame_size`）。
    FrameFree,
    /// 建立/恢复帧指针（v20 A4）：`in` 槽 = 源、`out` 槽 = 目标，可带 imm。
    ///
    /// 序言里把 **fp ← sp**（x86 `mov rbp, rsp`）/ **fp ← sp + frame_size**
    /// （riscv `addi x8, x2, frame`、arm64 `addimmx x29, sp, frame`）；
    /// 尾声里把 **sp ← fp**（push 机制；同一条指令、方向反过来绑）。
    FrameSet,
    /// 把寄存器保存到帧里（v20 A4，store_to_frame 机制）：Reg 槽[0] = 值、
    /// Reg 槽[1] = 基址、Imm 槽[0] = 偏移（riscv `sd`、arm64 `sturx`）。
    CalleeSave,
    /// 从帧里恢复寄存器（v20 A4）：形状同 [`Role::CalleeSave`]，load 方向。
    CalleeLoad,
    /// 尾声跳转（缺省用 `jump`；需要不同指令时单独声明）。
    EpilogueJump,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 与 serde 的 snake_case 命名一致（错误消息里直接给 TOML 写法）
        let s = serde_json_name(self);
        f.write_str(s)
    }
}

/// 角色的 TOML 写法（snake_case）。
fn serde_json_name(r: &Role) -> &'static str {
    match r {
        Role::Ret => "ret",
        Role::Jump => "jump",
        Role::Branch => "branch",
        Role::Test => "test",
        Role::Push => "push",
        Role::Pop => "pop",
        Role::FrameAlloc => "frame_alloc",
        Role::FrameFree => "frame_free",
        Role::FrameSet => "frame_set",
        Role::CalleeSave => "callee_save",
        Role::CalleeLoad => "callee_load",
        Role::EpilogueJump => "epilogue_jump",
    }
}

/// 角色**声明**（`[inst.<名>].roles` 的条目，v18 S9；v20 A6 加类限定）。
///
/// 两种写法，同一个机制：
///
/// - `"callee_save"` —— 无类语义的角色（唯一即可）；
/// - `{ role = "callee_save", class = "fpr" }` —— **有寄存器类**语义的角色：
///   同一个能力在 GPR 与 FPR 上要用**不同指令**时分开申报（arm64 的
///   `STURX`/`STURD` 都是"保存到帧"，但只能存各自类别的寄存器）。
///
/// **宽度不在这里**（v20 V8 起）：搬运族的宽度写在指令的 `data_width` 上，
/// 由 `dsl/codegen/moves.rs` 连同方向/寄存器族一起派生——`roles` 只留
/// **操作数结构说不出来**的语义（"这条指令是干什么用的"：调用/返回/跳转/
/// 帧/栈参数/保存恢复）。同一个能力在两类寄存器上要用不同指令时才写 `class`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RoleDecl {
    /// 无类语义：`roles = ["ret"]`。
    Plain(Role),
    /// 表写法：`{ role = "callee_save", class = "fpr" }`。
    Table {
        role: Role,
        /// 寄存器类限定（缺省 = 不限类，按"裸能力"参与解析）。
        #[serde(default)]
        class: Option<RoleClass>,
    },
}

/// 角色申报里的**寄存器类限定**（v20 A6）。
///
/// 只区分发射侧真正要分派的两族：同一个能力（如"存到帧"）在 GPR 与 FPR 上
/// 要用不同指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoleClass {
    /// 通用寄存器（整数/指针）。
    Gpr,
    /// 浮点/向量寄存器文件里的标量或向量寄存器。
    Fpr,
}

impl RoleClass {
    /// TOML/诊断里用的名字。
    pub fn name(self) -> &'static str {
        match self {
            RoleClass::Gpr => "gpr",
            RoleClass::Fpr => "fpr",
        }
    }
}

impl RoleDecl {
    /// 角色本体。
    pub fn role(&self) -> Role {
        match self {
            RoleDecl::Plain(r) => *r,
            RoleDecl::Table { role, .. } => *role,
        }
    }
    /// 声明的类限定（无类语义 → None = 不限类）。
    pub fn class(&self) -> Option<RoleClass> {
        match self {
            RoleDecl::Plain(_) => None,
            RoleDecl::Table { class, .. } => *class,
        }
    }
    /// 是否就是这个角色（不比较类；按类选请用 `role_name_for_class`）。
    pub fn is(&self, r: Role) -> bool {
        self.role() == r
    }
}

impl fmt::Display for RoleDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RoleDecl::Plain(r) => f.write_str(serde_json_name(r)),
            RoleDecl::Table { role, class } => {
                f.write_str(serde_json_name(role))?;
                if let Some(c) = class {
                    write!(f, "={}", c.name())?;
                }
                Ok(())
            }
        }
    }
}

/// 指令效果标签。
///
/// v14 前是自由字符串，生成器 `match e.as_str()` 的兜底分支把打错的标签静默
/// 变成 `EffectKind::Custom(0)`（既不报错也不生效）。改枚举后未知标签由 serde
/// 直接拒绝并列出候选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    /// 无副作用纯运算。
    Pure,
    /// 读内存。
    Read,
    /// 写内存。
    Write,
    /// 条件分支（+ Label 槽 → branch_targets）。
    Branch,
    /// 无条件跳转（+ Label 槽 → branch_targets）。
    Jump,
    /// 调用。
    Call,
    /// 返回。
    Ret,
    /// 陷入（ud2/ebreak——`Trap` lowering 取无操作数的那条）。
    Trap,
    /// 纯寄存器移动（regalloc 的 coalesce 依据；效果语义等同 `Pure`）。
    Move,
}

/// `[asm.pseudo.<名>]` — 汇编器伪指令（v18 S3e；v20 V10 改 `asm` 声明形态）。
///
/// 汇编期的**文本级**多指令展开（`.equ`/`.macro` 的结构化兄弟）：不碰编码器、
/// 不碰 lowering——`parse_insts` 遇到与某条伪指令的 `asm` **前导字面**对得上的行，
/// 就按该模板切实参、逐行代入 `emit` 模板，再让**同一套汇编器**装配展开出的每一行。
///
/// ```toml
/// [asm.pseudo.<名>]
/// name = "li"                     # 声明标识（唯一即可；与写法无关，诊断/变体门用它）
/// asm  = "li {rd}, {imm}"         # **书写规范**（与 [inst.<名>].asm 同义）：`{名字}` 就是参数
/// emit = [                        # 展开行；`{名字}` 只能引用 asm 里声明过的参数
///   "lui {rd}, (({imm} + 0x800) >> 12)",
///   "addi {rd}, {rd}, ((({imm} + 0x800) & 0xfff) - 0x800)",
/// ]
/// ```
///
/// 规则：
///
/// - **`name` 只是标识**：非空、唯一即可，不必出现在写法里（`name = "load_imm"` +
///   `asm = "li {rd}, {imm}"` 合法）。分派看**写法**：`asm` 首段的首词是分派键，
///   运行时按它选候选（同键多条写法按声明序逐个试）；
/// - **参数表就是 `asm` 里的 `{名字}`**（按首次出现序）——不再有第二份 `params`
///   清单：改一处就够，名字对不上是**校验期错误**而不是运行期静默错替换；
/// - 汇编期按 `asm` 的**字面段**切实参（`li x1, (a + b)` 与内存操作数都能写）：
///   字面分隔符少一个 / 多一段 / 尾部多东西都是**报错**（回显写法），不是"整行不匹配"；
/// - `emit` 行就是普通汇编文本，其中的**算术表达式由既有表达式求值器求值**
///   （`+ - * / % << >> & | ^ ~`、括号、`.equ` 符号）——本能力不引入新的表达式语言；
/// - 实参是**文本**：写 `{imm}` 做算术时请自己加括号（`({imm} + 0x800)`），否则会
///   撞上运算符优先级；
/// - `emit` 行可以是**别的伪指令**（递归展开，深度上限 16 防环）；
/// - 单指令 `assemble()` API 只接受**展开成 1 条指令**的伪指令；多条要用
///   `TargetAssembler::parse_insts`（整段汇编）。
///
/// 未实现（如实记录）：按谓词分派同名多条（汇编期没有 IR 属性可判）、
/// `pseudo_fold`（反汇编折叠回伪指令——那是指令级模式识别，属另一件事）。
/// **`[asm.pseudo.<名>]` 的体**（v21 W7）：表头就是 [`PseudoDef::name`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PseudoBody {
    /// 书写模板（`li {rd}, {imm}`）：首段首词是**分派键**，`{名字}` 就是参数。
    pub asm: AsmList,
    /// 展开模板行（至少一行；`{参数}` 会被实参文本替换）。
    pub emit: Vec<String>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
}

/// **`[asm.immfn.<名>]` 的体**（v21 W7）：表头就是修饰名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImmFnBody {
    /// 同一语义的若干**等价写法**（至少一条）：`{0}` = 内层表达式的位置。
    pub texts: Vec<String>,
    /// 值语义：`{0}` = 内层表达式的值，按既有表达式语言求值。
    pub expr: String,
}

/// **`[asm.reloc.<名>]` 的体**（v21 W8）：表头就是重定位名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelocBody {
    /// 宿主语义——有限集合，新增语义才需要宿主代码。
    pub semantics: RelocSemantics,
    /// GOT与TLS槽必须显式声明PC基准；直接absolute／pc_relative已定义基准。
    #[serde(default)]
    pub pc_relative: Option<bool>,
    /// 目标地址计算的页粒度；只用于普通相对地址，不改变指令字段缩放。
    #[serde(default)]
    pub page_bits: u8,
    /// 绑定的操作数槽（须是 `kind = "imm"` 的槽）。**省略** = 仅给该指令的
    /// **label 槽**外部引用命名（v27 M6-98：`BL` 的 `call26`），对象层按
    /// `(格式, 名字)` 查目标约定的链接器重定位类型表。
    #[serde(default)]
    pub operand: Option<String>,
    /// 重定位值的链接期加减（缺省 0）。
    #[serde(default)]
    pub addend: Option<i64>,
    /// **值变换**（v21 W8，可选）：先把 `d = target − site + addend` 过一遍该
    /// `[asm.immfn.<名>]` 的 `expr` 再放进 `operand` 的位段（riscv 的 hi/lo）。
    #[serde(default)]
    pub via: Option<String>,
    /// **补丁宽度（字节）**（v27 M6-112，可选）：绝对重定位的补丁区间宽度。
    /// 由编码推导：fixed/mixed 为指令字长，prefix_scan 为连续立即数字段。
    /// 显式值必须与推导一致，不能截取指令而丢掉高位或 opcode。
    #[serde(default)]
    pub width: Option<u32>,
    /// 可选编码形态断言：slot 对应 prefix_scan 尾部整数，inst 对应固定/混合指令字。
    /// 缺省从编码形态推导，不受目标指针大小或 ISA 名称影响。
    #[serde(default)]
    pub fixup: Option<RelocFixup>,
}

/// **汇编器侧数据**（v21 W7/W8）：`[asm]` —— 按名字索引的表（**表头 = 名字**，
/// 与 `[family.<名>]` 同一形态）。
///
/// 解析期降级进既有内部载体：`[asm.pseudo.<名>]` → [`IsaModel::pseudo`]、
/// `[asm.immfn.<名>]` → [`Conventions::imm_fn`]、`[asm.reloc.<名>]` → [`IsaModel::reloc`]；
/// 因此生成器与校验只见内部表示（与 `[family.<名>]` → `templates` 同一手法）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsmSection {
    /// 伪指令（`[asm.pseudo.<名>]` 的 v21 新居）：表头 = 名字。
    #[serde(default)]
    pub pseudo: BTreeMap<String, PseudoBody>,
    /// 立即数修饰（`[asm.immfn.<名>]` 的 v21 新居）：表头 = 修饰名。
    #[serde(default)]
    pub immfn: BTreeMap<String, ImmFnBody>,
    /// 重定位（`[asm.reloc.<名>]` 的 v21 新居）：表头 = 重定位名。
    #[serde(default)]
    pub reloc: BTreeMap<String, RelocBody>,
}

/// 汇编器伪指令（`[asm.pseudo.<名>]`，v18 S3e）：汇编期的文本级多指令展开。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PseudoDef {
    /// 声明标识：非空、**唯一**即可（诊断与变体门用它；与 `asm` 的写法无关）。
    pub name: String,
    /// 书写模板（`li {rd}, {imm}`）：首段首词是**分派键**，`{名字}` 就是参数。
    pub asm: AsmList,
    /// 展开模板行（至少一行；`{参数}` 会被实参文本替换）。
    pub emit: Vec<String>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
}

/// `[pred.<名>]` — 派生谓词属性（v18 S3f）。
///
/// 给 `[[lower.<op>]]`/`树型匹配` 的 `when` 用一个**有名字的布尔属性**，值 = 1/0：
///
/// ```toml
/// [pred.<名>]
/// name = "is_64"
/// expr = { eq = ["rs1_width", 64] }
///
/// [[lower.<op>]]
/// op = "Iadd"
/// when = { eq = ["is_64", 1] }
/// ```
///
/// 规则：
///
/// - `expr` 就是普通的结构化谓词（与 `when` 同一套语法与校验）；
/// - 派生可以引用**别的派生**（解析期展开成基础属性上的表达式，故不是递归求值）；
/// - 名字不得与[核心属性](super::pred::PRED_ATTRS)重名（否则静默遮蔽）；
/// - 依赖属性缺失时该派生为**假**（与核心属性"未知即假"一致）。
///
/// 展开在解析期完成，下游（校验/生成）只看到基础属性上的谓词——生成器不改判定逻辑。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeriveDef {
    /// 属性名（`when` 里按此引用）。
    /// **内部载体**（v21 W10）：由 `[pred.<名>]` 的表头填，TOML 里不再写 `name`。
    #[serde(skip)]
    pub name: String,
    /// 谓词表达式（与 `[[lower.<op>]].when` 同语法）。
    pub expr: toml::Value,
}

/// `[asm.reloc.<名>]` — 重定位表项（v18 S3d，取代 `GlobalReloc` 枚举）。
///
/// 指令只写 `reloc = "<name>"` 引用本表；**语义是宿主契约**（有限、ISA 无关：
/// [`RelocSemantics`]），"这条指令把重定位值编进哪个槽"是本表的数据。
///
/// ```toml
/// [asm.reloc.<名>]
/// name = "abs64"                 # 指令引用：reloc = "abs64"
/// semantics = "absolute"         # 宿主语义（absolute / pc_relative）
/// slot = "imm64"                 # 绑定到哪个操作数槽（fixup 落点由它派生）
/// addend = 0                     # 可选：重定位值的链接期加减
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelocDef {
    /// 引用名（指令的 `reloc` 字段用它；全 ISA 唯一）。
    pub name: String,
    /// 宿主语义——有限集合，新增语义才需要宿主代码。
    pub semantics: RelocSemantics,
    /// 保留目标声明的GOT／TLS寻址基准，不按名字或宿主架构猜测。
    #[serde(default)]
    pub pc_relative: Option<bool>,
    /// 对齐目标及PC后再相减；0为字节基准，不能从宿主内存页反推。
    #[serde(default)]
    pub page_bits: u8,
    /// 绑定的操作数槽（须是 `kind = "imm"` 的槽）。**略 = 仅命名**（label 槽外部
    /// 引用用，v27 M6-98）。
    #[serde(default)]
    pub operand: Option<String>,
    /// 重定位值的链接期加减（缺省 0）。
    #[serde(default)]
    pub addend: Option<i64>,
    /// **值变换**（v21 W8，可选）：`d = target − site + addend` 先过该 `[asm.immfn.<名>]`
    /// 的 `expr` 再进字段（riscv 的 hi/lo 走这条路，于是宿主补丁器可整条删除）。
    #[serde(default)]
    pub via: Option<String>,
    /// 见 [`RelocDef::width`]。
    #[serde(default)]
    pub width: Option<u32>,
    /// 见 [`RelocDef::fixup`]。
    #[serde(default)]
    pub fixup: Option<RelocFixup>,
}

/// 绝对重定位的 **fixup 落点**（v27 M6-112）。
///
/// - `slot`：指令末尾该槽的字节区间——x86 `MOVABS_GLOBAL` 的 imm64；
/// - `inst`：指令**起始**（补丁宽度由编码字长给）——A64 的 MOVW/MOVN 族，链接器
///   改写整条指令字里的 16 位立即数位段（R_AARCH64_MOVW_UABS_G0..G3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RelocFixup {
    /// 指令末尾该槽的字节区间（缺省）
    #[default]
    Slot,
    /// 指令起始（配合 `width`）
    Inst,
}

/// 重定位的**宿主语义**（与宿主 `RelocKind` 一一对应）。
///
/// - `absolute`：把符号的绝对地址写进本指令绑定的槽（fixup = 指令末尾该槽的
///   字节区间 ⇒ 槽宽即补丁宽度，如 x86 `MOVABS_GLOBAL` 的 imm64）；
/// - `pc_relative`：写 `目标 − 指令起始`（fixup = 指令起始；补丁宽度 = 指令字长）。
///   具体落到哪些位段由**该 ISA 的 reloc patcher** 决定（riscv 按 opcode 分写
///   hi20/lo12，arm64 写 imm26/imm19）——那是 ISA 数据之外唯一的宿主代码，
///   "新增语义才需要宿主代码"这条边界由本枚举守住。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelocSemantics {
    /// 绝对地址（宿主 `RelocKind::absolute(槽字节数)`）。
    Absolute,
    /// PC 相对（宿主 `RelocKind::relative(指令字长, 0)`）。
    PcRelative,
    /// 完整符号地址的GOT槽；寻址基准必须由pc_relative明确声明。
    Got,
    /// 线程指针相对偏移，不能传入普通符号地址补丁计算。
    TlsThreadOffset,
    /// 定义模块 TLS 块内的符号偏移。
    TlsModuleOffset,
    /// 保存线程偏移的 GOT 槽位置；寻址基准由 pc_relative 显式声明。
    TlsGotThreadOffset,
    /// 动态解析所需模块编号／块内偏移索引对的位置。
    TlsGotDynamicIndex,
    /// 局部动态模型的模块 TLS 块解析索引位置。
    TlsGotModuleIndex,
    /// TLS 描述符的解析器及参数槽位置。
    TlsGotDescriptor,
    /// 带 TLS 符号身份的描述符调用松弛标记。
    TlsDescriptorCall,
}

impl RelocSemantics {
    /// 目标声明到共享 TLS 位置的唯一投影；不复制边界编号。
    pub const fn tls_kind(self) -> Option<forge_ir::TlsRelocationKind> {
        use forge_ir::TlsRelocationKind as T;
        match self {
            Self::TlsThreadOffset => Some(T::ThreadOffset),
            Self::TlsModuleOffset => Some(T::ModuleOffset),
            Self::TlsGotThreadOffset => Some(T::GotThreadOffset),
            Self::TlsGotDynamicIndex => Some(T::GotDynamicIndex),
            Self::TlsGotModuleIndex => Some(T::GotModuleIndex),
            Self::TlsGotDescriptor => Some(T::GotDescriptor),
            Self::TlsDescriptorCall => Some(T::DescriptorCall),
            _ => None,
        }
    }

    /// 有直接偏移或标记语义的 TLS 种类不接受 PC 基准；槽寻址必须显式选择。
    pub fn address_is_relative(self, declaration: Option<bool>) -> Result<bool, String> {
        if self == Self::Got {
            return declaration.ok_or_else(|| "GOT relocation must declare pc_relative".into());
        }
        if let Some(kind) = self.tls_kind() {
            return match (kind.allows_pc_relative(), declaration) {
                (true, Some(relative)) => Ok(relative),
                (true, None) => Err("TLS GOT relocation must declare pc_relative".into()),
                (false, None | Some(false)) => Ok(false),
                (false, Some(true)) => {
                    Err("TLS block offset or call marker cannot use a PC base".into())
                }
            };
        }
        if declaration.is_some() {
            return Err("ordinary relocation already defines its address base".into());
        }
        Ok(self == Self::PcRelative)
    }
}

/// `[[override]]` 表项（v18 S7d）：`key` = 点分路径，`value` = 新值。
///
/// 与 `include` 一样属于**组合键**：loader 用它替换被包含文件里的旧行，
/// 合并文本里既没有 `[[override]]` 块、也没有旧行。模型登记只为 schema/文档一致。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverrideDef {
    /// 点分路径，如 `meta.version` / `conventions.cond.eq.code`。
    pub key: String,
    /// 新值（TOML 标量或数组；loader 渲染成 `key = <值>` 一行）。
    pub value: toml::Value,
}

/// 操作数使用：**DSL 声明的名字** + 槽 + 角色（`asm = "add {dst:r:out}, {src:r}"`）。
///
/// 名字是作者面唯一的事实源：它既是 `asm` 模板里的占位符名（`{dst}`），
/// 也是**生成的 `Inst` 变体字段名**（v18 S7d）。编码位置（位域名 / modrm 角色）
/// 另行派生，不再借用名字——历史实现把"位域名"直接当字段名，于是
/// `asm = "add {dst:r:out}, {src:r}"` 生成出 `Inst::Iadd { dst, src }`：
/// 作者写的名字在用户面**完全没有意义**。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandUse {
    /// `ops` 里声明的操作数名（= `asm` 占位符名 = 生成字段名）。
    pub name: String,
    /// [operand.<名字>] 槽名。
    pub slot: String,
    /// 角色覆盖（缺省 "in"）。
    #[serde(default)]
    pub role: Option<OperandRole>,
}
