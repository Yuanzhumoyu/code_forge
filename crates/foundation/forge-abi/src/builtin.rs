//! 内置约定规则（**数据**，TOML 文本）：`c` / `win64` / `sysv64` / `aapcs64` / `lp64d`。
//!
//! 它们只描述**规则**，不含任何寄存器名——寄存器由 `conventions/*.toml` 的绑定给出
//! （见 `crate::binding`）。写在这里是为了让"约定"成为可读、可 diff、可测试的数据，
//! 而不是散落在生成器里的 if-else。
//!
//! 出处：SysV AMD64 ABI / Microsoft x64 ABI / AAPCS64 / RISC-V psABI。
//! **已知简化**（A6 扩展，逐条列在规则 `note` 里，绝不含糊过去）：
//!
//! - SysV 小聚合按 eightbyte 合并 INTEGER/SSE/SSEUP，未对齐字段走 MEMORY；
//!   x87/扩展浮点与超过 16 字节的向量聚合尚未接入扩展寄存器分类；
//! - AAPCS64 的 HFA 用 `slots = "hfa"`（按类型取成员数：`{f32}` 占 1 个、
//!   `{f32,f32,f32,f32}` 占 4 个），**不是**写死 4/2——写死会让单成员 HFA 白吃寄存器；
//!   同质判定只认**浮点**成员（`{i64,i64}` 是"2×XLEN 整数槽"，不是 HFA）；
//!   寄存器不够时整块走栈并耗尽 FP 池；整数组按自然对齐选择起点，HVA 按同宽短向量叶的目标对象布局分配；
//! - 变参的"未命名实参"按 `Signature::fixed_count` 分界；va_list 的内存形态只声明
//!   目标布局与取参规则，由后端根据计划中的命名参数边界物化；
//! - 只有 SysV 声明池跨度元信息；其他内置约定不附加参数计数。自定义协议通过
//!   hidden.variadic 声明值源、对象位宽与落点，不复用隐含的 LEN 语义。
//! - LP64D 的命名浮点与混合叶字段按资源条件分类，失败继续整数规则；
//!   大整数及间接聚合变参按实际指针载体推进，完整跨架构执行仍需独立验收。
//! - revision 使用 Forge 对当前规则的修订标识，并非声称完整实现某版官方 psABI。
//!   后续 ABI 语义变更须升级标识，源码重排、诊断文案等不改变修订。
//!
//! 寄存器绑定（**(ISA, 约定) → 具体寄存器**）是**另一份数据**：`conventions/*.toml`
//! 经 [`bindings`] 嵌入，[`registry`] 把它们和规则一起装成可直接用的注册表。

use crate::binding::AbiBinding;
use crate::error::AbiError;
use crate::registry::AbiRegistry;
use crate::rules::AbiRules;

/// C 家族共享的兜底规则（其余约定都从它派生）。
pub const C: &str = r#"
name = "c"
revision = "forge-c-1"
position = "by_class"
int_pool = "int"
float_pool = "float"
stack_align = 16
stack = { slot_bytes = 8, first_offset_slots = 0 }
classify = [
  { when = { kind = "float", size_le = 8 },  do = { direct = { pool = "float" } } },
  { when = { kind = "vector", size_le = 16 }, do = { direct = { pool = "float" } } },
  { when = { kind = "vector", size_gt = 16 }, do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "aggregate", size_le = 16 }, do = { direct = { pool = "int", slots = "register" } } },
  { when = { kind = "aggregate", size_gt = 16 }, do = { stack = {} } },
  { when = { kind = "scalar", size_le = 8 },  do = { direct = { pool = "int" } } },
]
fallback = { stack = {} }
"#;

/// Windows x64：int/float **共享位置计数**、32 字节 shadow space、
/// 变参保持共享位置、>8B 聚合按引用传、sret 指针在 RCX。
/// 变参浮点还复制到对应 GPR，单指针 va_list 遍历 home 槽和后续栈参数。
pub const WIN64: &str = r#"
name = "win64"
revision = "forge-win64-5"
parent = "c"
position = "by_position"
shadow_bytes = 32
stack = { slot_bytes = 8, first_offset_slots = 2, caller_copy_min_align = 16 }
aliases = ["c"]  # 这台机器（x86_64）上的 C 约定就是 Win64——整套代答（规则 + 绑定）
classify = [
  { when = { kind = "float", size_le = 8 },   do = { direct = { pool = "float" } } },
  # 普通 Win64 的 16 字节向量参数占当前位置的指针槽，返回值仍走 XMM0。
  { when = { kind = "vector", size_le = 15 }, do = { direct = { pool = "float" } } },
  { when = { kind = "vector" }, do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "aggregate", size_non_word = 8 }, do = { indirect = { via = "caller_stack_copy" } } },
  # **>8 字节整数标量按引用**（v27 M6-85，`WA-52`）：win64 实测入口是 `mov 0x8(%rcx),%rax`
  #（RCX 是指针）。此前当普通标量塞整数槽（RCX:RDX）⇒ 与 LLVM 混链 AV。
  { when = { kind = "scalar", size_gt = 8 },  do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "aggregate" },            do = { direct = { pool = "int" } } },
  { when = { kind = "scalar" },               do = { direct = { pool = "int" } } },
]
# 返回位：**独占**（不落回上面的参数池——x64 的标量返回在 RAX/XMM0，参数却从 RCX 起）。
ret_classify = [
  { when = { kind = "float", size_le = 8 },      do = { direct = { pool = "ret_float" } } },
  { when = { kind = "vector", size_le = 16 },    do = { direct = { pool = "ret_float" } } },
  # **16 字节整数标量按 XMM0 返回**（v27 M6-84，`WA-52`）：实测 LLVM 的 `extern "C"` 出口是
  # `movdqa (%rsp),%xmm0`。Rust ABI 的 `u128` 返回是 RAX:RDX，但那条路在降级层就是**两个
  # `i64`**（不会出现单个 16 字节标量），所以这条规则只对 C 家族生效。
   { when = { kind = "scalar", size_gt = 8, size_le = 16 }, do = { direct = { pool = "ret_float", mapping = "vector" } } },
  { when = { kind = "aggregate", size_non_word = 8 },  do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "vector", size_gt = 16 },    do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "aggregate" },               do = { direct = { pool = "ret_int" } } },
  { when = { kind = "scalar" },                  do = { direct = { pool = "ret_int" } } },
]
hidden = { sret = [{ input = { kind = "source_parameter", pool = "int" }, echo = { pool = "ret_int" } }], va_list = "win64_home", variadic_copies = [{ from = "float", to = "int", when = { kind = "float" } }] }
callee_saved = { pools = ["cs_gpr", "cs_fpr"], includes_fp = true }
variadic_stack_only = false
extensions = { callee_ignores_upper_bits = true }
tail_calls = { allowed = true, must_match_stack = true }
note = "使用者的 C 兼容约定之一；寄存器名/编号由 AbiBinding 给出（见 conventions/win64-x86_64.toml）"
"#;

/// SysV AMD64：rdi/rsi/rdx/rcx/r8/r9 + xmm0-7、128 字节红区、`%al` 报向量寄存器数、
/// 聚合显式使用 eightbyte 策略，混合寄存器池作为一次事务分配。
pub const SYSV64: &str = r#"
name = "sysv64"
revision = "forge-sysv64-3"
parent = "c"
red_zone = 128
# `first_offset_slots = 2`：**不是** psABI 的 1，而是"本实现的被调方帧"里的槽数——序言
# 总是 `push fp`，所以从 `rbp` 看第一个栈实参在 `[rbp + 16]`（返回地址 + 保存的 fp 各一槽）。
# 2026-10-01 实测：写 1（只算返回地址）时，sysv64 的第 7 个整数形参读到的是**返回地址**
# （`test_jit_sysv64_seventh_integer_arg_comes_from_the_stack`）；win64/aapcs64/lp64d 本来
# 就是 2，只有这一份漏了。
stack = { slot_bytes = 8, first_offset_slots = 2 }
classify = [
  { when = { kind = "float", size_le = 8 },   do = { direct = { pool = "float" } } },
  { when = { kind = "vector", size_le = 16 }, do = { direct = { pool = "float" } } },
  { when = { kind = "vector", size_gt = 16 }, do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "aggregate" }, do = { eightbyte = { int_pool = "int", float_pool = "float" } } },
  { when = { kind = "scalar", size_le = 8 },  do = { direct = { pool = "int" } } },
  # **≤16 字节的整数标量是两个整数槽**（v27 M6-85，`WA-52`）：SysV 的 `i128` 走 rdi:rsi 一类。
  # 原来只有 `size_le = 8` 的规则 ⇒ 16 字节标量落到 `fallback`（栈），那是**静默错值**。
  { when = { kind = "scalar", size_le = 16 }, do = { direct = { pool = "int", slots = 2 } } },
]
ret_classify = [
  { when = { kind = "float", size_le = 8 },      do = { direct = { pool = "ret_float" } } },
  { when = { kind = "vector", size_le = 16 },    do = { direct = { pool = "ret_float" } } },
  { when = { kind = "aggregate", size_gt = 16 }, do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "vector", size_gt = 16 },    do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "aggregate", size_le = 16 }, do = { eightbyte = { int_pool = "ret_int", float_pool = "ret_float" } } },
  { when = { kind = "scalar", size_le = 8 },     do = { direct = { pool = "ret_int" } } },
  # **≤16 字节整数标量返回两个整数寄存器**（v27 M6-85）：SysV 的 `i128` 走 RAX:RDX。
  { when = { kind = "scalar", size_le = 16 },    do = { direct = { pool = "ret_int", slots = 2 } } },
]
hidden = { sret = [{ input = { kind = "source_parameter", pool = "int" }, echo = { pool = "ret_int" } }], variadic = [{ pool = "va_meta", carrier = { integer = { bits = 8 } }, value = { kind = "register_span", pool = "float" } }], va_list = "sysv_reg_save" }
callee_saved = { pools = ["cs_gpr"], includes_fp = true }
extensions = { callee_ignores_upper_bits = true }
tail_calls = { allowed = true, must_match_stack = true }
note = "基础 eightbyte INTEGER/SSE/SSEUP 分类；x87 与扩展向量 ABI 尚未接入"
"#;

/// AAPCS64：x0-x7/v0-v7、**HFA ≤4**、>16B 返回走 **x8** 间接结果寄存器、
/// 变参使用寄存器保存区与栈溢出区，形参至少扩到 32 位。
pub const AAPCS64: &str = r#"
name = "aapcs64"
revision = "forge-aapcs64-6"
parent = "c"
# `first_offset_slots = 0`：**本实现的 arm64 被调方帧基址 = 入口 sp**（序言
# `sub sp,#frame; …; add x29, sp, #frame`，保存的 fp/lr 在帧内 `[x29-16]/[x29-8]`），
# A64 的 `bl` 不压返回地址 ⇒ 第一个栈实参就在 `[x29]`。x86 的 2 不适用
# （那算的是 `push fp` 之后的 `[rbp+16]`）。M6-97 用 QEMU 真执行校准。
stack = { slot_bytes = 8, first_offset_slots = 0, named_scalar_placement = "least_significant" }
aliases = ["c"]  # arm64 上的 C 约定
classify = [
  { when = { kind = "float", size_le = 8 },      do = { direct = { pool = "float", on_exhaustion = "exhaust" } } },
  { when = { kind = "vector", size_le = 16 },    do = { direct = { pool = "float", on_exhaustion = "exhaust" } } },
  { when = { kind = "aggregate", hfa_max = 4 },  do = { direct = { pool = "float", slots = "hfa", mapping = "fields", on_exhaustion = "exhaust" } } },
  { when = { kind = "aggregate", homogeneous_vectors = { max_members = 4, member_bytes = [8, 16] } },  do = { direct = { pool = "float", slots = "field_count", mapping = "fields", on_exhaustion = "exhaust" } } },
  { when = { kind = "aggregate", size_le = 16 }, do = { direct = { pool = "int", slots = "register", start_align = { natural = { max_slots = 2 } }, on_exhaustion = "exhaust" } } },
  { when = { kind = "aggregate", size_gt = 16 }, do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "int", size_le = 16 },      do = { direct = { pool = "int", slots = "register", start_align = { natural = { max_slots = 2 } }, on_exhaustion = "exhaust" } } },
  { when = { kind = "scalar" },                  do = { direct = { pool = "int" } } },
]
ret_classify = [
  { when = { kind = "float", size_le = 8 },      do = { direct = { pool = "ret_float" } } },
  { when = { kind = "vector", size_le = 16 },    do = { direct = { pool = "ret_float" } } },
  { when = { kind = "aggregate", hfa_max = 4 },  do = { direct = { pool = "ret_float", slots = "hfa", mapping = "fields" } } },
  { when = { kind = "aggregate", homogeneous_vectors = { max_members = 4, member_bytes = [8, 16] } },  do = { direct = { pool = "ret_float", slots = "field_count", mapping = "fields" } } },
  { when = { kind = "aggregate", size_le = 16 }, do = { direct = { pool = "ret_int", slots = "register" } } },
  { when = { kind = "int", size_le = 16 },      do = { direct = { pool = "ret_int", slots = "register" } } },
  { when = { kind = "aggregate", size_gt = 16 }, do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "vector", size_gt = 16 },    do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "scalar" },                  do = { direct = { pool = "ret_int" } } },
]
hidden = { sret = [{ input = { kind = "fixed", pool = "sret" } }], va_list = "aapcs64_struct" }
callee_saved = { pools = ["cs_gpr", "cs_fpr"], includes_link = true }
extensions = { widen_to_bits = 32 }
# 未命名实参**走寄存器**（x0-x7 / v0-v7，溢出才上栈）——AAPCS64 的 `va_list` 是
# `{__stack, __gr_top, __vr_top, __gr_offs, __vr_offs}` 的**计数式**结构：被调方把自己用过的
# **通用/向量寄存器**存进保存区、`va_arg` 按 `__gr_offs`/`__vr_offs`（从负值数到 0）从保存区取、
# 数到 0 再落到 `__stack`。这套结构只在"未命名实参确实进寄存器"时才讲得通。
# 2026-10-01 修正：此前写的是 `true`（只走栈）——那与保存区语义矛盾（同一个模式先例：lp64d
# 也是这么写的，照 psABI 定本核对后确认不符，见 `docs/archive/varargs-plan.md` §5）。
# `forge-isa abi check` 的"可疑组合"告警就是抓这个矛盾的（声明了保存区却只走栈）。
variadic_stack_only = false
tail_calls = { allowed = true, must_match_stack = true }
note = "HFA 用连续浮点槽表达；不足时整块走栈并耗尽 FP 池；自然对齐 16 的整数组从偶数槽开始；聚合变参按同质成员或整数载体读取；短向量聚合使用连续向量槽"
"#;

/// 内置绑定文本（随 crate 数据，见 `conventions/README.md`）。
///
/// 顺序无关（绑定按 `(isa, conv)` 索引），列在这里是为了让 `forge-isa abi list`
/// 有稳定的枚举序。
pub const BINDING_FILES: &[&str] = &[
    include_str!("../conventions/win64-x86_64.toml"),
    include_str!("../conventions/rust-x86_64.toml"),
    include_str!("../conventions/sysv64-x86_64.toml"),
    include_str!("../conventions/aapcs64-arm64.toml"),
    include_str!("../conventions/lp64d-riscv64.toml"),
    include_str!("../conventions/ilp32d-riscv32.toml"),
];

/// 解析全部内置绑定。
pub fn bindings() -> Result<Vec<AbiBinding>, AbiError> {
    let mut out = Vec::with_capacity(BINDING_FILES.len());
    for text in BINDING_FILES {
        let b = AbiBinding::from_toml(text)?;
        b.validate()?;
        out.push(b);
    }
    Ok(out)
}

/// **开箱可用的注册表**：内置规则 + 内置绑定（无宿主钩子）。
///
/// `forge-isa abi` 与集成测试从这里起步，宿主再按需 `insert_rules_toml` /
/// `insert_binding_toml` / `insert_hooks` 加自己的。
pub fn registry() -> Result<AbiRegistry, AbiError> {
    let mut r = AbiRegistry::with_builtin_rules()?;
    for b in bindings()? {
        r.insert_binding(b)?;
    }
    Ok(r)
}

/// RISC-V LP64D：a0-a7/fa0-fa7、**按类**计数、最多两个浮点或浮点／整数叶字段，
/// 字段映射允许填充；寄存器不足时按整数规则传递，>2×XLEN 聚合按引用。
/// 变参未命名实参**走整数寄存器**（定本口径，2026-10-01 落地）。
///
/// 本约定不附加 LEN 实参；参数计数协议只能由自己的 hidden.variadic 数据声明。
///
/// **变参四条按定本**（2026-10-01 核对 `riscv-cc.adoc` 原文后一起改完，缺一条就会静默读错值）：
/// ① `variadic_stack_only = false`（未命名实参走 a0-a7，溢出上栈）；② `variadic_classify`
/// 按**整数约定**分类（变参的浮点也进整数池）；③ 保存区只装整数参数寄存器（`float_slot = 0`）；
/// ④ 保存区**紧贴入口 `sp`**（`contiguous = true`），`va_list` 初值 = 保存区起点 + 已用整数
/// 寄存器数 × 槽宽，于是它先走完寄存器里的变参、再接着走栈上的变参。守卫
/// `invariants.rs::lp64d_variadic_arguments_follow_the_psabi` 逐条钉住这四件。
/// 共同 D 浮点规则只维护一次；XLEN 参数由约定明确给出，不能从宿主宽度猜测。
fn riscv_d_rules(name: &str, slot: u32, va_list: &str) -> String {
    include_str!("../conventions/riscv-d.rules.tmpl")
        .replace("$NAME", name)
        .replace("$SLOT", &slot.to_string())
        .replace("$PAIR", &(slot * 2).to_string())
        .replace("$VA", va_list)
}

/// **Rust ABI（x86_64）**：寄存器与 win64 相同，但 **128 位标量不按引用/向量**。
///
/// 实测 LLVM（本仓库）：`fn(u64) -> u128` 的 Rust ABI 返回是 **RAX:RDX**
/// （`mov %rcx,%rdx; mov $3,%eax`），参数也是两个整数槽；只有 `extern "C"` 才走
/// 「参数按引用 + 返回 XMM0」。所以 C 家族那份规则（`win64`）**不能**套到 Rust ABI 上
/// （v27 M6-86，`WA-52`）。
pub const RUST_ABI: &str = r#"
name = "rust"
revision = "forge-rust-x86-2"
parent = "win64"
return_position = "by_class"
classify = [
  { when = { kind = "float", size_le = 8 },    do = { direct = { pool = "float" } } },
  { when = { kind = "vector", size_le = 16 },  do = { direct = { pool = "float" } } },
  { when = { kind = "vector", size_gt = 16 },  do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "aggregate", size_gt = 8 }, do = { indirect = { via = "caller_stack_copy" } } },
  { when = { kind = "aggregate" },             do = { direct = { pool = "int" } } },
  { when = { kind = "scalar", size_le = 8 },   do = { direct = { pool = "int" } } },
  # LLVM 的 Rust 整数分槽允许最后一个寄存器与栈共同承载一个值。
  { when = { kind = "scalar", size_le = 16 },  do = { direct = { pool = "int", slots = 2, on_exhaustion = { split = { stack_align = 8 } } } } },
]
ret_classify = [
  { when = { kind = "float", size_le = 8 },     do = { direct = { pool = "ret_float" } } },
  { when = { kind = "vector", size_le = 16 },   do = { direct = { pool = "ret_float" } } },
  { when = { kind = "aggregate", size_gt = 8 }, do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "vector", size_gt = 16 },   do = { indirect = { via = "hidden_sret" } } },
  { when = { kind = "aggregate" },              do = { direct = { pool = "ret_int" } } },
  { when = { kind = "scalar", size_le = 8 },    do = { direct = { pool = "ret_int" } } },
  { when = { kind = "scalar", size_le = 16 },   do = { direct = { pool = "ret_int", slots = 2 } } },
]
note = "Rust ABI（x86_64）：128 位标量走两个整数槽/寄存器（实测 LLVM 用 RAX:RDX）；寄存器由绑定给出"
"#;

/// 内置约定文本（名字, TOML）。顺序即依赖顺序（子约定在父之后）。
pub static ALL: std::sync::LazyLock<Vec<(&str, String)>> = std::sync::LazyLock::new(|| {
    vec![
        ("c", C.to_string()),
        ("win64", WIN64.to_string()),
        ("rust", RUST_ABI.to_string()),
        ("sysv64", SYSV64.to_string()),
        ("aapcs64", AAPCS64.to_string()),
        ("lp64d", riscv_d_rules("lp64d", 8, "riscv_save_area")),
        ("ilp32d", riscv_d_rules("ilp32d", 4, "riscv32_save_area")),
    ]
});

/// 解析全部内置约定（已展开继承）。
pub fn rules() -> Result<Vec<AbiRules>, AbiError> {
    // 内置与外部声明共用展开和校验入口，避免出现两套继承语义。
    let mut registry = AbiRegistry::new();
    let mut out = Vec::new();
    for (_, text) in ALL.iter() {
        let declaration = crate::AbiRulesDecl::from_toml(text)?;
        let name = declaration.name.clone();
        registry.insert_rules_decl(declaration)?;
        out.push(registry.rules(&name).expect("just inserted").clone());
    }
    Ok(out)
}
