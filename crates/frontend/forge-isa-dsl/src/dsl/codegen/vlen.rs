//! 前缀扫描编解码：实现 ModRM/SIB、REX/REX2、VEX/EVEX 格式语义。
//!
//! `generate()` 按 `[encoding].kind = "prefix_scan"` 分派，不检查 ISA 名称。
//! 寄存器身份、编码映射和地址类别来自谱；格式字段仍遵循上述前缀协议，
//! 因此该路径不代表支持任意前缀布局。定宽与混合编码使用各自的生成器。

use super::super::model::*;
use super::super::shared::parse_u64;
use super::{InstInfo, register_encoding, sign_extend_ts};
use proc_macro2::TokenStream;
use quote::quote;

fn encoded(fid: &syn::Ident) -> syn::Ident {
    quote::format_ident!("__encoded_{}", fid.to_string().trim_start_matches("r#"))
}

fn encoded_index(fid: &syn::Ident) -> syn::Ident {
    quote::format_ident!("{}_index", encoded(fid))
}

fn encode_register(slot: &OperandSlot, value: TokenStream) -> TokenStream {
    if slot.registers.is_some() {
        let enc = register_encoding::encoder(slot);
        let name = &slot.name;
        quote! { u64::from(#enc(#value).ok_or_else(|| format!("operand {} rejects register {:?}", #name, #value))?) }
    } else {
        quote! { u64::from(<Reg as forge_ir::PhysReg>::to_index(#value)) }
    }
}

/// 解码构造位于候选自身的 Option 闭包内，编码洞只拒绝该候选，不中断其它同码形式。
fn field_ctor_expr(slot: &OperandSlot, value: TokenStream) -> TokenStream {
    if slot.kind != OperandKind::Reg {
        return value;
    }
    let class = super::reg_class_expr(slot);
    let decoded = register_encoding::decode_class(slot, value, class);
    quote! { (#decoded)? }
}

fn field_ctor_expr_view(slot: &OperandSlot, value: TokenStream, view: Option<u16>) -> TokenStream {
    let class = if view.is_some() {
        super::reg_class_expr(slot)
    } else {
        quote! { RegClass::GPR(__opsize * 8) }
    };
    let decoded = register_encoding::decode_class(slot, value, class);
    quote! { (#decoded)? }
}

fn memory_value(slot: &OperandSlot) -> TokenStream {
    let base = register_encoding::decode_class(slot, quote! { __base }, quote! { __acl });
    let index = register_encoding::decode_class(slot, quote! { code }, quote! { __acl });
    quote! { MemRef {
        base: if __base_absent { None } else { Some((#base)?) },
        index: match __index_code { None => None, Some(code) => Some((#index)?) },
        disp: __disp, scale: __scale,
    } }
}

// ─────────────────────── 变长 encode/decode（迭代 3）───────────────────────

fn rex_push(model: &IsaModel, payload: TokenStream) -> Result<TokenStream, String> {
    Ok(match model.prefix_byte(PrefixEffect::Rex)? {
        Some(base) => quote! { __bytes.push(#base | ((#payload) as u8)); },
        None => quote! { return Err("encoding requires a declared rex prefix".into()); },
    })
}

/// 尺寸前缀按声明选择；默认尺寸、字节操作和 REX.W 由各自格式表达。
fn opsize_push(model: &IsaModel) -> Result<TokenStream, String> {
    let default = u16::from(model.encoding.default_opsize.unwrap_or(32)) / 8;
    let mut arms = Vec::new();
    for entry in model.conventions.prefix_scan.iter().flatten() {
        for effect in &entry.effects {
            if let PrefixEffect::Opsize(bits) = effect {
                let bytes = bits / 8;
                let byte = entry.bounds()?.0;
                // 默认尺寸不用前缀，即使表中声明了同宽覆盖。
                if bytes != default {
                    arms.push(quote! { #bytes => __bytes.push(#byte), });
                }
            }
        }
    }
    Ok(quote! { match __opsize {
        #default => {},
        #(#arms)*
        1 | 8 => {},
        _ => return Err("operand width has no declared prefix encoding".into()),
    } })
}

/// 变长 form 的字段语义解析结果。
struct VlenCtx {
    /// 是否 opsize 语义（有 Reg 操作数 → 由寄存器宽度推导）。
    has_opsize: bool,
    /// opsize 值表达式（u64）：操作数 Reg 的 width()。
    opsize_expr: Option<TokenStream>,
    /// 固定前缀字节表达式（u8）：fields.prefix / 数字 / 0。
    /// 固定前缀字节表达式序列（多条时按书写序发射；求值为 0 = 该条不产字节）。
    prefix_exprs: Vec<TokenStream>,
    /// REX.W 位表达式（u64）：auto（opsize==64）/ fields.w / 0。
    rex_w_expr: TokenStream,
    /// ModRM 语义（`+r` 形式为 None）。
    modrm: Option<Modrm>,
    /// 固定 ModRM 字节（无操作数：MFENCE 0F AE F0）；与 modrm 互斥。
    modrm_fixed: Option<u64>,
    /// modrm reg 字段值表达式（u64）：rr → 操作数 0；ext → fields.ext。
    reg_expr: Option<TokenStream>,
    /// modrm rm 字段值表达式（u64；内存形式 = 基址）。
    rm_expr: Option<TokenStream>,
    /// modrm reg 操作数是否 8 位寄存器（sil/dil/spl/bpl 需 REX 前缀才能编码）。
    reg_is_byte: bool,
    /// modrm rm 操作数是否 8 位寄存器（同上）。
    rm_is_byte: bool,
    /// 内存形式位移表达式（i64；rr/ext 为 None）。
    disp_expr: Option<TokenStream>,
    /// 内存形式**是否无基址**（`bool` 表达式；只有 memref 有）。`true` = x86 的
    /// 无基址形态（`mod=00` + `SIB.base=101` + disp32，即绝对地址）。
    abs_expr: Option<TokenStream>,
    /// 内存形式的**地址 register 宽度 ≠ 缺省地址宽**（`bool` 表达式；只有内存形式有）。
    /// `true` ⇒ 需要地址尺寸覆盖前缀（x86 的 `0x67`：`[eax]` 是 32 位地址）。
    addr_ovr_expr: Option<TokenStream>,
    /// 尾部立即数字节数（form.imm / 8）。
    imm_bytes: usize,
    /// VEX 语义（form.vex 存在时）：map/pp/w/l 值表达式（u64）。
    vex: Option<VexCtx>,
    /// EVEX 语义（form.evex 存在时；AVX-512 最小集）。
    evex: Option<EvexCtx>,
    /// `+r` 形式 opcode 基值（50/58/B8/C8...）；None = 普通 opcode。
    opcode_reg: Option<u64>,
    /// rex_w = "always"：恒发 REX.W（+r 的 mov_imm64/bswap）。
    rex_w_always: bool,
    /// 本指令的寄存器字段**能不能装下 EGPR**（索引 ≥ 16）——x86 = 槽的寄存器组 >16 项
    /// （APX 的 r16..r31）。true 才发射 REX2 分支：16 项的槽永远走老路，生成物里
    /// 一行都不多（"能力由数据声明"）。同时它也是"本指令能不能用 EGPR"的唯一判据
    /// （VEX/EVEX 与 0F38/0F3A 表达不了 ⇒ 生成期 fail-closed，见 `vlen_ctx`）。
    egpr: bool,
    /// 每个操作数的寄存器视图：(槽 class 组名, 固定宽度位)。固定宽度 =
    /// 槽 class 组的宽度（如 [gpr32] → 32）；class=None → 多态（None）。
    reg_view: Vec<Option<u16>>,
    /// decode 宽度 guard：固定宽度 Reg 操作数（16/32/64）→ `__opsize == w`。
    decode_width_guard: Option<u16>,
    /// decode 反向宽度 guard：SSE field-w 系 w=0 → `__opsize != 64`。
    decode_width_neq64: bool,
}

/// VEX 编码上下文（迭代 4）。
struct VexCtx {
    map_expr: TokenStream,
    pp_expr: TokenStream,
    w_expr: TokenStream,
    l_expr: TokenStream,
    /// vvvv 语义：操作数 ≥3 且第 3 个是 reg 槽 → ~op2（有源）；否则 0x0F。
    has_src: bool,
}

/// EVEX 编码上下文（AVX-512：reg-reg 与内存形式、压缩位移、opmask/broadcast/z）。
struct EvexCtx {
    /// opcode map（mm，0/1/2 → 0F/0F38/0F3A）。
    map_expr: TokenStream,
    /// 前缀（pp：0 无 / 1 66 / 2 F3 / 3 F2）。
    pp_expr: TokenStream,
    /// REX.W 位。
    w_expr: TokenStream,
    /// 向量长度 L'L（0/1/2 → 128/256/512 位）。
    l_val: u64,
    /// broadcast 位（P2 bit4；0/1）。
    b_val: u64,
    /// 零掩码位 z（P2 bit7；0/1）。
    z_val: u64,
    /// opmask aaa 表达式（u8；P2 bit2-0）：掩码操作数（kreg 类槽）的寄存器
    /// 索引 & 7；无掩码操作数 → 0。
    aaa_expr: Option<TokenStream>,
    /// 压缩位移缩放 N（disp8 × N；1 = 不缩放）。
    disp_scale: u64,
    /// 三操作数有源（vvvv=~op1/op2）。
    has_src: bool,
}

/// 解析后的 ModRM 映射（v15：来自 `modrm = { reg = …, rm = … }`）。
///
/// v14 的 `ModrmKind` 六变体把"哪个操作数进哪个字段"编在名字里，编码与解码
/// 各写一张位置表（`(Kind, i) → 字段`）。现在只存索引，两个方向都由索引推出：
/// `i == reg` → reg 字段、`i == rm` → rm 字段（内存形式则是 base/MemRef）、
/// 其余 → VEX.vvvv。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Modrm {
    /// ModRM.reg 的来源操作数索引；None = 固定扩展码。
    reg: Option<usize>,
    /// 固定扩展码（`reg` 为 None 时有效）。
    ext: u64,
    /// ModRM.rm 的来源操作数索引。
    rm: Option<usize>,
    /// 固定 ModRM 地址字段；不消耗寄存器操作数，编码与解码使用同一掩码。
    fixed_address: Option<(u64, u64)>,
    /// rm 是内存形式（`"[名字]"`，mod≠11）。
    mem: bool,
    /// rm 槽是 `mem` 类（带 base/disp/index/scale）；false = `reg` 类，仅 `[base]`。
    memref: bool,
}

impl Modrm {
    fn is_mem(self) -> bool {
        self.mem
    }
    /// 解析映射：操作数名 → 索引；方括号 → 内存形式；rm 槽 kind → memref 风味。
    fn resolve(map: &ModrmMap, info: &InstInfo, names: &[String]) -> Result<Self, String> {
        let ctx = || format!("[inst.{}].modrm", info.inst.name);
        let idx_of = |n: &str| -> Result<usize, String> {
            names.iter().position(|x| x == n).ok_or_else(|| {
                format!(
                    "{}: '{n}' 不是已声明的操作数名（ops: {}）",
                    ctx(),
                    names.join(", ")
                )
            })
        };
        // reg 缺省 = op0（首个操作数；S3 约定"数组序 = 编码序"，reg 恒在 op0）
        let (reg, ext) = match &map.reg {
            Some(ModrmReg::Ext(v)) => (None, *v),
            Some(ModrmReg::Op(n)) => (Some(idx_of(n)?), 0),
            None => {
                if names.is_empty() {
                    return Err(format!("{}: reg 缺省需要至少 1 个操作数", ctx()));
                }
                (Some(0), 0)
            }
        };
        // rm 缺省 = 最后操作数（2 操作数→op1、3 操作数 VEX/EVEX→op2）
        let (mem, rm_name) = map.rm_operand();
        if let Some(rm) = info
            .inst
            .fields
            .as_ref()
            .and_then(|fields| fields.get("rm"))
        {
            let mode = info
                .inst
                .fields
                .as_ref()
                .and_then(|fields| fields.get("mod"))
                .ok_or_else(|| format!("{}: fixed rm requires an explicit mod field", ctx()))?;
            if rm_name.is_some() || mem || *rm > 7 || *mode > 3 {
                return Err(format!(
                    "{}: invalid or conflicting fixed ModRM address fields",
                    ctx()
                ));
            }
            return Ok(Self {
                reg,
                ext,
                rm: None,
                fixed_address: Some((*mode, *rm)),
                mem: false,
                memref: false,
            });
        }
        let rm = match rm_name {
            Some(n) => idx_of(n)?,
            None => names.len() - 1,
        };
        let rm_kind = info
            .operands
            .get(rm)
            .map(|(_, _, s, _)| s.kind)
            .ok_or_else(|| format!("{}: rm 操作数 {rm} 越界", ctx()))?;
        if mem && !matches!(rm_kind, OperandKind::Reg | OperandKind::Mem) {
            return Err(format!(
                "{}: rm = \"[{n}]\" 指向 {} 槽——内存形式只能引用 reg（仅基址）\
                 或 mem（base/disp/index/scale）槽",
                ctx(),
                rm_kind.kind_name(),
                n = rm_name.unwrap()
            ));
        }
        // 非内存形式 rm 必须是 reg 槽；缺省 rm 落到末尾 imm/cond/label（如 ext
        // 形式）时给出显式提示。
        if !mem && rm_kind != OperandKind::Reg {
            let hint = if rm_name.is_none() {
                "（rm 缺省 = 最后操作数；请显式写 rm = \"<名字>\"）"
            } else {
                ""
            };
            return Err(format!(
                "{}: rm 指向 {} 槽——非内存形式 rm 必须是 reg 槽{hint}",
                ctx(),
                rm_kind.kind_name()
            ));
        }
        Ok(Self {
            reg,
            ext,
            rm: Some(rm),
            fixed_address: None,
            mem,
            memref: mem && rm_kind == OperandKind::Mem,
        })
    }
}

/// 汇编和谱内样本消费相同的字段角色，不能把数据宽度约束套到地址寄存器上。
pub(super) fn address_operand(
    info: &InstInfo,
    model: &IsaModel,
    index: usize,
) -> Result<bool, String> {
    Ok(model.is_prefix_scan()
        && vlen_ctx(info, model)?
            .modrm
            .is_some_and(|m| m.mem && m.rm == Some(index)))
}

/// 本指令的映射位（REX2 的 M0）：escape 恰为 `[0x0F]` ⇒ 1（0F 映射），否则 0（legacy）。
///
/// REX2 的 M0 **取代** `0F` 字节，所以这个位必须与"要不要发 escape 字节"同源判断
/// （编码侧 `if !__rex2 { push(0x0F) }`、译码侧给译码器补一个虚拟 `0F`）。
fn escape_m0(esc: Option<&[u8]>) -> bool {
    matches!(esc, Some([0x0F]))
}

/// REX2 前缀发射（APX）：`0xD5` + payload = `M0 R4 X4 B4 W R3 X3 B3`。
///
/// `reg`/`idx`/`rm` 是三个寄存器字段的**值表达式**（u64；`+r` 形式没有的字段传常量 0）。
/// 第 4 位（bit 4）分别进 payload 的 R4/X4/B4，低 3 位（bit 3..0）进 payload 的
/// R3/X3/B3——与 legacy REX 的位置一致（所以 W 仍在 payload 的 bit 3）。
fn gen_rex2_push(
    model: &IsaModel,
    m0: bool,
    reg: &TokenStream,
    idx: Option<&TokenStream>,
    rm: Option<&TokenStream>,
    rex_w: &TokenStream,
) -> Result<TokenStream, String> {
    let Some(byte) = model.prefix_byte(PrefixEffect::Rex2)? else {
        return Ok(
            quote! { return Err("register encoding requires a declared rex2 prefix".into()); },
        );
    };
    let m0 = if m0 {
        quote! { 0x80u64 }
    } else {
        quote! { 0u64 }
    };
    let zero = quote! { 0u64 };
    let idx = idx.unwrap_or(&zero);
    let rm = rm.unwrap_or(&zero);
    Ok(quote! {
        __bytes.push(#byte);
        __bytes.push((#m0 | (((#reg >> 4) & 1) << 6) | (((#idx >> 4) & 1) << 5)
            | (((#rm >> 4) & 1) << 4) | ((#rex_w) << 3) | (((#reg >> 3) & 1) << 2)
            | (((#idx >> 3) & 1) << 1) | ((#rm >> 3) & 1)) as u8);
    })
}

/// GPR 编码空间的上界加一；非寄存器／内存槽 = `None`。
///
/// 只用于判断字段是否可能需要 REX2。显式表按编码值计算，不能按物理编号或
/// 表的条目数计算；默认直接编码仍沿用组容量。u64 容纳 u32 编码加一，
/// 使非法大编码在 32 位宿主上也能走后续容量诊断，而非先溢出。
///
/// **只数 GPR 类**：`fpr32`（zmm0..zmm31）也是 32 项，但那是 EVEX 自己的扩展位
/// （X'/V'/R'），与 REX2 无关——把它算进来会让所有 AVX-512 指令被误判成
/// "需要 EGPR 编码"。
fn slot_reg_capacity(m: &IsaModel, slot: &OperandSlot) -> Option<u64> {
    if !matches!(slot.kind, OperandKind::Reg | OperandKind::Mem) {
        return None;
    }
    if slot.registers.is_some() {
        return register_encoding::entries(m, slot)
            .ok()?
            .into_iter()
            .filter(|(class, _, _)| matches!(class, RegClass::GPR(_)))
            .map(|(_, _, code)| u64::from(code) + 1)
            .max();
    }
    let classes: Vec<RegClass> = match (&slot.class, &slot.classes) {
        (Some(c), _) => vec![*c],
        (None, Some(cs)) => cs.clone(),
        (None, None) => Vec::new(),
    };
    classes
        .iter()
        .filter(|c| matches!(c, RegClass::GPR(_)))
        .filter_map(|c| m.names_of(*c).ok().map(|n| n.len() as u64))
        .max()
}

fn vlen_ctx(info: &InstInfo, m: &IsaModel) -> Result<VlenCtx, String> {
    let form = &info.form;
    let fields = info.inst.fields.as_ref();
    let field_val = |k: &str| fields.and_then(|f| f.get(k)).copied().unwrap_or(0);
    // 每个 Reg 操作数的固定宽度（槽 class 组宽**字节**；class=None → 多态 None）。
    // 单位是字节：与生成代码里的 `__opsize`（字节）同口径。
    let reg_view: Vec<Option<u16>> = info
        .operands
        .iter()
        .map(|(_, _, s, _)| {
            if s.kind == OperandKind::Reg {
                s.class.as_ref().map(|c| c.bytes())
            } else {
                None
            }
        })
        .collect();
    // opsize：数字 ≥8 → 固定宽度；数字 <8 → 操作数序号（宽度由该
    // 操作数寄存器推导，如 opsize=0 取 op0 的 RAX→64/EAX→32）；`"max"` → 全部
    // Reg 操作数宽度取最大（无目的槽的同宽指令——CMP/TEST，见 `Opsize::Max`）；
    // 缺省 = 第一个 Reg 槽操作数。指令级覆盖（Instruction.opsize）优先于 form 级。
    let form_opsize = match form.opsize.clone() {
        // v21 W4 / D4 #14：`"auto"` = **第一个 Reg 操作数**驱动宽度（取代 `"s<N>"` 的位置写法）。
        // 共享 form 上没法点名操作数，而"寄存器操作数驱动宽度"正是这些 form 的真实语义。
        // 在这里一次性归一成 `Slot(idx)`，下游两条 match 只认 Slot/Reg/…。
        Some(Opsize::Auto) => {
            let idx = info
                .operands
                .iter()
                .position(|(_, _, s, _)| s.kind == OperandKind::Reg)
                .ok_or_else(|| {
                    format!(
                        "[inst.{}].opsize = \"auto\": 没有 Reg 操作数可驱动宽度（显式写名字或位宽）",
                        info.inst.name
                    )
                })?;
            Some(Opsize::Slot(idx as u16))
        }
        other => other,
    };
    let rex_w_override = form.rex_w;
    let (has_opsize, opsize_expr) = match &form_opsize {
        Some(o) => match o {
            Opsize::Reg(width) => (true, Some(quote! { #width })),
            Opsize::Slot(idx) => {
                let idx = *idx;
                let (_, fid, slot, _) = info.operands.get(idx as usize).ok_or_else(|| {
                    format!(
                        "[inst.{}]: form opsize slot ={} references missing operand {:?}",
                        info.inst.name,
                        idx,
                        info.operands.len()
                    )
                })?;
                if slot.kind != OperandKind::Reg {
                    return Err(format!(
                        "[inst.{}]: form opsize slot ={} must reference a reg operand (got {})",
                        info.inst.name,
                        idx,
                        slot.kind.kind_name()
                    ));
                }
                // 生成代码的 `__opsize` 是**字节**，`PhysReg::width()` 是**位**。
                (true, Some(quote! { (#fid.width() / 8) }))
            }
            // Named 在 collect_inst_infos 已解析成 Slot（按 ops 声明序）
            Opsize::Named(n) => {
                return Err(format!(
                    "[inst.{}].opsize = \"{n}\": 未解析的操作数名（需要 ops 声明）",
                    info.inst.name
                ));
            }
            // Auto 已在本函数入口归一成 Slot（第一个 Reg 操作数）
            Opsize::Auto => {
                return Err(format!(
                    "[inst.{}].opsize = \"auto\": 未归一（内部错误）",
                    info.inst.name
                ));
            }
            // Out 在 collect_inst_infos 已解析成 Slot（按 out/inout 角色）
            Opsize::Out => {
                return Err(format!(
                    "[inst.{}].opsize = \"out\": 未解析（需要 ops 声明）",
                    info.inst.name
                ));
            }
            // max：折叠成 `w0.max(w1)...`（Reg 槽逐个 `.width()`）。混宽 IR
            // 降级（`icmp(PTR, I32)`）按宽者编码 = upcast 结果宽度。
            Opsize::Max => {
                let widths: Vec<TokenStream> = info
                    .operands
                    .iter()
                    .filter(|(_, _, s, _)| s.kind == OperandKind::Reg)
                    .map(|(_, fid, _, _)| quote! { (#fid.width() / 8) })
                    .collect();
                let Some((first, rest)) = widths.split_first() else {
                    return Err(format!(
                        "[inst.{}]: opsize = \"max\" needs at least one reg operand",
                        info.inst.name
                    ));
                };
                (true, Some(quote! { #first #(.max(#rest))* }))
            }
        },
        // 无 opsize 键 → 无 opsize 语义（SSE 等宽度由 fields.w 固定，不参与
        // 66/REX.W 前缀推导）。需要推导的 form 显式声明 opsize = 序号。
        None => (false, None),
    };
    // decode 宽度 guard：`__opsize == w`。仅对有 opsize 语义且非 SSE field-w
    // 系（w 字段固定，REX.W 与 opsize 无关）的指令；w=0 的 SSE 系需要反向
    // `__opsize != 64`（MOVD w=0 vs MOVQ w=1 同 opcode 区分）。
    // 指令级覆盖优先（cvtsi2sd 合并：opsize=s1 驱动 REX.W）。
    // 多类槽（reg_view=None）且 opsize=Slot：w 位 = REX.W = (__opsize==8)。
    let rex_w_key = rex_w_override;
    // 默认尺寸、已声明的尺寸覆盖与 REX.W 才能在扫描状态中表达。不能只认
    // 16/32/64：后端声明 opsize24 后，固定 24 位指令也必须检查同一状态。
    let scanned_width = |bytes: u16| {
        bytes == u16::from(m.encoding.default_opsize.unwrap_or(32)) / 8
            || m.conventions.prefix_scan.iter().flatten().any(|entry| {
                entry.effects.iter().any(|effect| match effect {
                    PrefixEffect::Opsize(bits) => *bits / 8 == bytes,
                    PrefixEffect::Rex | PrefixEffect::Rex2 => bytes == 8,
                    _ => false,
                })
            })
    };
    let (decode_width_guard, decode_width_neq64) = if rex_w_key == Some(RexW::Field) {
        let w0 = fields.and_then(|f| f.get("w")).copied() == Some(0);
        (None, w0)
    } else if !has_opsize {
        (None, false)
    } else if let Some(n) = &form_opsize {
        match n {
            // `r<宽>`：固定宽度要求。**1 字节（8 位）不发守卫**——同下面 Slot 分支的
            // 长注释：`__opsize` 只可能取 2/4/8，要求 `== 1` 会让 arm 永远解不出来
            // （v20 V10 实测：`opsize = 8` 的 `setcc byte ptr [mem], cc` 解不回来）。
            Opsize::Reg(width) if scanned_width(*width) => (Some(*width), false),
            Opsize::Reg(_) => (None, false),
            Opsize::Slot(idx) => match reg_view.get(*idx as usize).copied().flatten() {
                // 多类槽（gprx）：宽度由前缀扫描的 __opsize 决定（字段按
                // __opsize 视图构造）——decode guard 必须放宽（无条件），
                // 否则无前缀 32 位形态（__opsize=4）被拒（固定 _32 变体
                // 删除后主指令需自反解 16/32/64——DSL 回填修复对称缺口）。
                None => (None, false),
                // **8 位（1 字节）操作数没有 opsize 前缀可查**：66（16 位）与 REX.W
                // （64 位）都不表示它，`__opsize` 只可能取 2/4/8 —— 要求
                // `__opsize == 1` 会让解码**永远失败**（v20 V10 加 8 位 ALU 族时实测：
                // `00 00`（`add [rax], al`）解不出来）。与下面缺省分支的
                // `find(|w| *w == 2 || *w == 4 || *w == 8)` 同一口径。
                Some(w) if !scanned_width(w) => (None, false),
                Some(w) => (Some(w), false),
            },
            // Named 已在 collect_inst_infos 解析（此分支不可达）
            Opsize::Named(_) => (None, false),
            // Auto 已在本函数入口归一成 Slot（此分支不可达）
            Opsize::Auto => (None, false),
            // Out 已在 collect_inst_infos 解析成 Slot（此分支不可达）
            Opsize::Out => (None, false),
            // max：编码宽度是运行期取宽的结果，非静态形态 → guard 无条件
            // （同多类槽 Slot；字段按扫描出的 __opsize 视图构造，自反解 16/32/64）。
            Opsize::Max => (None, false),
        }
    } else {
        (
            reg_view
                .iter()
                .flatten()
                .copied()
                .find(|w| scanned_width(*w)),
            false,
        )
    };
    // 前缀（**可以是多条**：x86 的 `acquire lock` = F2 + F0，按书写序发射）
    let prefix_exprs: Vec<TokenStream> = match &form.prefix {
        None => Vec::new(),
        Some(p) => p
            .parts()
            .iter()
            .map(|s| match s.as_str() {
                "field" => {
                    let v = field_val("prefix");
                    quote! { #v as u8 }
                }
                // `"opsize"`：66 由 opsize 驱动（上面的 66 分支发），这里不产字节。
                other => {
                    let v = parse_u64(other).unwrap_or(0);
                    quote! { #v as u8 }
                }
            })
            .collect(),
    };
    // REX.W：显式声明优先；有 opsize 语义且未声明 → 默认 opsize==64 驱动。
    // 指令级覆盖（Instruction.rex_w）优先于 form 级。
    let rex_w_expr: TokenStream = match rex_w_override {
        Some(RexW::Auto) => quote! { if __opsize == 8 { 1u64 } else { 0u64 } },
        Some(RexW::Field) => {
            let v = field_val("w");
            quote! { #v as u64 }
        }
        None if has_opsize => quote! { if __opsize == 8 { 1u64 } else { 0u64 } },
        _ => quote! { 0u64 },
    };
    // modrm reg/rm/disp：`+r` 形式与无 ModRM 形式（REL32/NOOP）为 None；
    // modrm_fixed（无操作数固定 ModRM 字节）与 modrm 互斥。
    // v15-S3d：reg/rm 可缺省——reg 默认 op0、rm 默认最后 Reg 操作数；整条
    // `modrm` 省略且存在 Reg 操作数时，隐式用默认映射（reg-reg 形式）。
    let names: Vec<String> = info
        .inst
        .ops
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|e| e.split(':').next().unwrap_or("").trim().to_string())
        .collect();
    let default_map = ModrmMap {
        reg: None,
        rm: None,
    };
    // 显式结构段没有 ModRM 时，不能因为语义中有寄存器就凭空插入一个字节。
    // 这类寄存器必须是操作数表中的单一固定身份，编码和解码均从同一声明取得它。
    let declared_without_modrm = info
        .inst
        .segments
        .as_deref()
        .or_else(|| {
            info.inst.form.as_ref().and_then(|name| {
                m.forms
                    .iter()
                    .find(|f| &f.name == name)
                    .and_then(|f| f.segments.as_deref())
            })
        })
        .is_some_and(|segments| !segments.iter().any(|s| s.kind == SegKind::Modrm))
        && info
            .operands
            .iter()
            .filter(|(_, _, s, _)| s.kind == OperandKind::Reg)
            .all(|(_, _, s, _)| s.registers.as_ref().is_some_and(|r| r.len() == 1));
    let (modrm, reg_expr, rm_expr, disp_expr, abs_expr, addr_ovr_expr, reg_is_byte, rm_is_byte) =
        if form.opcode_reg.is_some() || form.modrm_fixed.is_some() {
            (None, None, None, None, None, None, false, false)
        } else {
            let has_reg = info
                .operands
                .iter()
                .any(|(_, _, s, _)| s.kind == OperandKind::Reg);
            let map = form.modrm.as_ref().or({
                if has_reg && !names.is_empty() && !declared_without_modrm {
                    Some(&default_map)
                } else {
                    None
                }
            });
            match map {
                None => (None, None, None, None, None, None, false, false),
                Some(modrm_form) => {
                    let modrm = Modrm::resolve(modrm_form, info, &names)?;
                    let fid = |i: usize| -> Result<syn::Ident, String> {
                        info.operands
                            .get(i)
                            .map(|(_, f, _, _)| f.clone())
                            .ok_or_else(|| format!("[inst.{}]: 操作数 {i} 越界", info.inst.name))
                    };
                    let reg_expr: TokenStream = match modrm.reg {
                        Some(i) => {
                            let r = encoded(&fid(i)?);
                            quote! { #r }
                        }
                        None => {
                            let ext = modrm.ext;
                            quote! { #ext }
                        }
                    };
                    let rm = modrm.rm.map(fid).transpose()?;
                    let rm_code = rm
                        .as_ref()
                        .map(|register| {
                            let code = encoded(register);
                            quote! { #code }
                        })
                        .unwrap_or_else(|| {
                            let fixed =
                                modrm.fixed_address.expect("无操作数的 rm 已校验固定字段").1;
                            quote! { #fixed }
                        });
                    let (rm_expr, disp_expr, abs_expr): (
                        TokenStream,
                        Option<TokenStream>,
                        Option<TokenStream>,
                    ) = if modrm.memref {
                        // mem 槽：base + disp（index/scale 由 SIB 段单独发射）。
                        // `base: None` = 无基址（模板里没写 `{base}`）⇒ 绝对地址：
                        // rm 取 SIB 的"无基址"编码 5，SIB 强制发射。
                        (
                            quote! { #rm_code },
                            Some(quote! { #rm.disp }),
                            Some(quote! { #rm.base.is_none() }),
                        )
                    } else if modrm.mem {
                        // reg 槽当基址：仅 [base]，disp 恒 0
                        (quote! { #rm_code }, Some(quote! { 0i64 }), None)
                    } else {
                        (quote! { #rm_code }, None, None)
                    };
                    // 8 位寄存器标记：索引 4-7（spl/bpl/sil/dil）无 REX 前缀会被解码成
                    // ah/ch/dh/bh，故这类操作数必须强制 REX（即使索引 <8）。内存形式的
                    // rm 是地址，不参与 8 位视图判定。
                    let slot_byte = |i: usize| {
                        info.operands
                            .get(i)
                            .map(|(_, _, s, _)| {
                                s.kind == OperandKind::Reg && s.byte_reg == Some(true)
                            })
                            .unwrap_or(false)
                    };
                    let reg_is_byte = modrm.reg.map(slot_byte).unwrap_or(false);
                    let rm_is_byte = !modrm.mem && modrm.rm.is_some_and(slot_byte);
                    // 地址尺寸覆盖：内存形式的基址/索引宽度 ≠ `[meta]` 地址宽（x86 在
                    // 64 位模式下 `[eax]`）⇒ 要发覆盖前缀（`0x67`）。只有本 ISA 声明了
                    // 该前缀（`addr_size_override`）时才可能为真；否则前缀字节为 0、
                    // 不发射。
                    let addr_ovr_expr = if m.addr_size_override()?.is_some() {
                        let aw = m.addr_class()?.bits();
                        if modrm.memref {
                            Some(quote! {
                                #rm.base.map_or(false, |__r: Reg| {
                                    <Reg as forge_ir::PhysReg>::width(__r) != #aw
                                }) || #rm.index.map_or(false, |__r: Reg| {
                                    <Reg as forge_ir::PhysReg>::width(__r) != #aw
                                })
                            })
                        } else if modrm.mem {
                            // 编码 arm 是对 `&Inst` 匹配，绑定是引用 ⇒ 解引用取宽度。
                            Some(quote! {
                                <Reg as forge_ir::PhysReg>::width(*#rm) != #aw
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (
                        Some(modrm),
                        Some(reg_expr),
                        Some(rm_expr),
                        disp_expr,
                        abs_expr,
                        addr_ovr_expr,
                        reg_is_byte,
                        rm_is_byte,
                    )
                }
            }
        };
    let imm_bytes = (form.imm.unwrap_or(0) / 8) as usize;
    let has_vector_source = modrm.is_some_and(|mm| {
        info.operands
            .iter()
            .enumerate()
            .any(|(i, (_, _, slot, _))| {
                Some(i) != mm.reg
                    && Some(i) != mm.rm
                    && slot.kind == OperandKind::Reg
                    && !slot.class.is_some_and(|c| matches!(c, RegClass::KReg(_)))
            })
    });
    let vex = if let Some(vs) = &form.vex {
        let f = |k: &str, key: &str| -> TokenStream {
            match vs_value(vs, k) {
                Some(v) => quote! { #v as u64 },
                None => {
                    let v = field_val(key);
                    quote! { #v as u64 }
                }
            }
        };
        // vvvv：操作数 ≥3 且第 3 个是 reg 槽 → 有源（~op2）
        let has_src = has_vector_source;
        Some(VexCtx {
            map_expr: f("map", "vex_map"),
            pp_expr: f("pp", "vex_pp"),
            w_expr: f("w", "vex_w"),
            l_expr: f("l", "vex_l"),
            has_src,
        })
    } else {
        None
    };
    // EVEX（AVX-512）：复用 VexSpec 数据键；l（0/1/2）为编译期 L'L 值。
    let evex = if let Some(es) = &form.evex {
        let f = |k: &str, key: &str| -> TokenStream {
            match vs_value(es, k) {
                Some(v) => quote! { #v as u64 },
                None => {
                    let v = field_val(key);
                    quote! { #v as u64 }
                }
            }
        };
        let has_src = has_vector_source;
        let l_val = match vs_value(es, "l") {
            Some(v) => v,
            None => field_val("evex_l"),
        };
        if l_val > 2 {
            return Err(format!(
                "[inst.{}]: evex l must be 0/1/2 (128/256/512), got {l_val}",
                info.inst.name
            ));
        }
        let b_val = match vs_value(es, "b") {
            Some(v) => v,
            None => field_val("evex_b"),
        };
        if b_val > 1 {
            return Err(format!(
                "[inst.{}]: evex b must be 0/1, got {b_val}",
                info.inst.name
            ));
        }
        let z_val = match vs_value(es, "z") {
            Some(v) => v,
            None => field_val("evex_z"),
        };
        if z_val > 1 {
            return Err(format!(
                "[inst.{}]: evex z must be 0/1, got {z_val}",
                info.inst.name
            ));
        }
        // opmask aaa：操作数中第一个 kreg 类槽（掩码寄存器）的索引 & 7；
        // 无 → 0（无掩码）。
        let aaa_expr = info
            .operands
            .iter()
            .find(|(_, _, s, _)| {
                s.kind == OperandKind::Reg
                    && s.class
                        .as_ref()
                        .is_some_and(|c| matches!(c, RegClass::KReg(_)))
            })
            .map(|(_, fid, _, _)| {
                let code = encoded(fid);
                quote! { (#code & 7) as u8 }
            });
        let disp_scale = match vs_value(es, "disp_scale") {
            Some(v) => v,
            None => field_val("evex_disp_scale"),
        };
        let disp_scale = if disp_scale == 0 { 1 } else { disp_scale };
        if disp_scale > 64 || disp_scale & (disp_scale - 1) != 0 {
            return Err(format!(
                "[inst.{}]: evex disp_scale must be a power of 2 ≤ 64, got {disp_scale}",
                info.inst.name
            ));
        }
        Some(EvexCtx {
            map_expr: f("map", "evex_map"),
            pp_expr: f("pp", "evex_pp"),
            w_expr: f("w", "evex_w"),
            l_val,
            b_val,
            z_val,
            aaa_expr,
            disp_scale,
            has_src,
        })
    } else {
        None
    };
    // ── EGPR（APX 的 r16..r31）能不能出现在本指令的寄存器字段里 ──
    // 判据 = 槽允许编码值 >=16（谱数据），实际出现时必须发 REX2。
    let slot_egpr = |i: usize| -> bool {
        info.operands
            .get(i)
            .and_then(|(_, _, s, _)| slot_reg_capacity(m, s))
            .is_some_and(|n| n > 16)
    };
    let egpr = match modrm {
        // ModRM 路径：reg 字段 / rm 字段（内存形式下 rm 是**地址**，它的组同时管
        // SIB 的 index 与 base）都可能装 EGPR。
        Some(mm) => mm.reg.map(slot_egpr).unwrap_or(false) || mm.rm.is_some_and(slot_egpr),
        // `+r` 路径：寄存器在 opcode 低 3 位（B8+rd 等）。
        None => form.opcode_reg.is_some() && slot_egpr(0),
    };
    // 只有**寄存器操作数**能装 EGPR 才值得生成期报错：内存形式的地址寄存器来自共享的
    // 地址类（`mem` 槽），让每条 VEX 指令都去换一个 16 项的地址槽不合理——那类走
    // **编码期 fail-closed**（VEX/EVEX arm 里守 `__rm/__idx >= 16`）。
    let egpr_reg = match modrm {
        Some(mm) => {
            mm.reg.map(slot_egpr).unwrap_or(false) || (!mm.mem && mm.rm.is_some_and(slot_egpr))
        }
        None => form.opcode_reg.is_some() && slot_egpr(0),
    };
    // **fail-closed**：两种前缀格式表达不了 EGPR——VEX/EVEX 是另一套编码（寄存器
    // 字段是 4/5 位但语义不同），REX2 的单个 M0 位只能选 legacy/0F 两个映射
    // （0F38/0F3A 只能靠 EVEX 扩展）。槽装得下 r16..r31 却编不出来时，在生成期
    // 就报错，而不是让汇编器收下一条编不出字节的指令。
    if egpr_reg {
        if form.vex.is_some() || form.evex.is_some() {
            return Err(format!(
                "[inst.{}]: 操作数槽的寄存器组有 EGPR（r16..r31），但本指令是 VEX/EVEX \
                 编码——那套前缀表达不了 EGPR。请把该槽限到 16 项的组（或改用 legacy/0F 映射）",
                info.inst.name
            ));
        }
        if form.escape.as_ref().is_some_and(|e| e.len() > 1) {
            return Err(format!(
                "[inst.{}]: escape = {:?}（0F38/0F3A 映射）表达不了 EGPR——REX2 的 M0 位\
                 只能选 legacy/0F。请把该槽限到 16 项的组",
                info.inst.name,
                form.escape.as_deref().unwrap_or(&[])
            ));
        }
    }
    Ok(VlenCtx {
        has_opsize,
        opsize_expr,
        prefix_exprs,
        rex_w_expr,
        modrm,
        modrm_fixed: form.modrm_fixed,
        reg_expr,
        rm_expr,
        reg_is_byte,
        rm_is_byte,
        disp_expr,
        abs_expr,
        addr_ovr_expr,
        imm_bytes,
        vex,
        evex,
        opcode_reg: form.opcode_reg,
        rex_w_always: form.rex_w == Some(RexW::Always),
        egpr,
        reg_view,
        decode_width_guard,
        decode_width_neq64,
    })
}

/// VEX/EVEX 字段来源：`"field"` → None（取 fields.vex_*/evex_*）；数字 → 固定值。
fn vs_value(vs: &VexSpec, key: &str) -> Option<u64> {
    let s = match key {
        "map" => vs.map.as_deref(),
        "pp" => vs.pp.as_deref(),
        "w" => vs.w.as_deref(),
        "l" => vs.l.as_deref(),
        "b" => vs.b.as_deref(),
        "z" => vs.z.as_deref(),
        "disp_scale" => vs.disp_scale.as_deref(),
        _ => None,
    }?;
    if s == "field" { None } else { parse_u64(s) }
}

/// 变长 encode：字节流（prefix → REX → escape → opcode → ModRM → imm）。
/// `pub(crate)`：由 `codegen::generate()` 按 `variable_length` 分派调用。
pub(crate) fn gen_vlen_encode(infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
    let sequence_encoding = super::fixed_sequence::encoding(infos, model);
    let mut arms = Vec::new();
    for info in infos {
        let vn = &info.vn;
        let ctx = vlen_ctx(info, model)?;
        // REX2 的 M0 位 = "本指令的映射是 0F"（escape 恰为 `[0x0F]`）；M0 取代那个字节。
        let m0 = escape_m0(info.form.escape.as_deref());
        let mut stmts: Vec<TokenStream> = Vec::new();
        // 所有字段先转换成编码值，REX/VEX、ModRM 和 SIB 只拆分这个值。
        // 映射表中的物理编号可以稀疏，不能据其大小判断需要哪些扩展位。
        for (position, (_, fid, slot, _)) in info.operands.iter().enumerate() {
            if !matches!(slot.kind, OperandKind::Reg | OperandKind::Mem) {
                continue;
            }
            let code = encoded(fid);
            if ctx
                .modrm
                .is_some_and(|mm| mm.mem && mm.rm == Some(position))
            {
                let address = model.addr_class()?;
                let override_class = model
                    .addr_size_override()?
                    .map(|(_, bytes)| RegClass::GPR(bytes * 8));
                let classes: Vec<_> = std::iter::once(address).chain(override_class).collect();
                let values = if slot.kind == OperandKind::Mem {
                    quote! { #fid.base.into_iter().chain(#fid.index) }
                } else {
                    quote! { std::iter::once(*#fid) }
                };
                stmts.push(quote! {
                    let mut __address_class = None;
                    for reg in #values {
                        let class = <Reg as forge_ir::PhysReg>::class(reg);
                        if ![#(#classes),*].contains(&class) || __address_class.is_some_and(|old| old != class) {
                            return Err("address registers require one supported address class".into());
                        }
                        __address_class = Some(class);
                    }
                });
            }
            let max = if slot.class.is_some_and(|c| matches!(c, RegClass::KReg(_))) {
                7u64
            } else if ctx.vex.is_some() || (ctx.evex.is_some() && slot.kind == OperandKind::Mem) {
                15
            } else if ctx.egpr || ctx.evex.is_some() {
                31
            } else {
                15
            };
            for (_, _, value) in register_encoding::entries(model, slot)? {
                if u64::from(value) > max {
                    return Err(format!(
                        "[inst.{}]: [operand.{}].registers encoding {value} does not fit prefix field (maximum {max})",
                        info.inst.name, slot.name
                    ));
                }
            }
            if slot.kind == OperandKind::Reg {
                let value = encode_register(slot, quote! { *#fid });
                stmts.push(quote! { let #code = #value;
                if #code > #max { return Err("register encoding exceeds prefix field".into()); } });
            } else {
                let idx = encoded_index(fid);
                let value = encode_register(slot, quote! { reg });
                stmts.push(quote! {
                    let #code = match #fid.base { Some(reg) => #value, None => 5 };
                    let #idx = match #fid.index { Some(reg) => #value, None => 4 };
                    if #code > #max || #idx > #max { return Err("address encoding exceeds prefix field".into()); }
                    if #fid.index.is_some() && #idx == 4 { return Err("address index encoding is reserved for no index".into()); }
                    if ![1, 2, 4, 8].contains(&#fid.scale) { return Err("invalid SIB scale".into()); }
                });
            }
        }
        // opsize → __opsize 局部（必须先于 66/REX 检查）
        let opsize_bind = if let Some(oe) = &ctx.opsize_expr {
            quote! { let __opsize:u16 = #oe; }
        } else {
            quote! { let __opsize:u16 = 0; }
        };
        // 固定槽和 form 的固定数据宽度都约束直接构造的 Inst；地址独立于数据。
        let mut width_checks: Vec<TokenStream> = Vec::new();
        for (i, (_, fid, slot, _)) in info.operands.iter().enumerate() {
            if slot.kind != OperandKind::Reg {
                continue;
            }
            let fixed_data = match info.form.opsize {
                Some(Opsize::Reg(bytes))
                    if !ctx.modrm.is_some_and(|m| m.mem && m.rm == Some(i))
                        && slot.classes().is_some_and(|cs| {
                            cs.len() > 1 && cs.iter().all(|c| matches!(c, RegClass::GPR(_)))
                        }) =>
                {
                    Some(bytes)
                }
                _ => None,
            };
            if let Some(w) = ctx.reg_view.get(i).copied().flatten().or(fixed_data) {
                let name_lit = syn::LitStr::new(&info.inst.name, proc_macro2::Span::call_site());
                width_checks.push(quote! {
                    if #fid.width() != (#w as u16) * 8 {
                        return Err(format!(
                            "{}: operand {} must be a {}-bit register (got {}-bit)",
                            #name_lit, #i, (#w as u16) * 8, #fid.width()
                        ));
                    }
                });
            }
        }
        stmts.push(opsize_bind);
        stmts.extend(width_checks);
        if ctx.has_opsize && ctx.vex.is_none() && ctx.evex.is_none() {
            stmts.push(opsize_push(model)?);
        }
        if let Some(expr) = &ctx.addr_ovr_expr {
            let byte = model
                .addr_size_override()?
                .expect("address override expression")
                .0;
            stmts.push(quote! { if #expr { __bytes.push(#byte); } });
        }
        // 所有格式先发共同前缀；+r、VEX/EVEX 也必须消费显式声明。
        for expr in &ctx.prefix_exprs {
            stmts.push(quote! { let __p = #expr; if __p != 0 { __bytes.push(__p); } });
        }
        // `+r` 形式（50+r/push、58+r/pop、B8+r/mov_imm64、C8+r/bswap）：
        // REX（always → 0x48|B；否则 reg≥8 → 0x41）+ [escape] + opcode|reg&7 + imm
        if let Some(base) = ctx.opcode_reg {
            let reg0 = encoded(&info.operands[0].1);
            let rex_always = ctx.rex_w_always;
            let w_bit: TokenStream = if rex_always {
                quote! { 1u64 }
            } else if ctx.has_opsize {
                ctx.rex_w_expr.clone()
            } else {
                quote! { 0u64 }
            };
            let push = rex_push(model, quote! { (#w_bit << 3) | ((__reg >> 3) & 1) })?;
            let legacy = quote! { if #w_bit != 0 || (__reg & 8) != 0 { #push } };
            let rex_emit: TokenStream = if ctx.egpr {
                // `+r` 的寄存器在 **opcode 低 3 位**（B8+rd / 50+rd）：扩展位走
                // **B4/B3**（REX.B 那一列），不是 R——放错列编出来是另一条指令。
                let push = gen_rex2_push(
                    model,
                    m0,
                    &quote! { 0u64 },
                    None,
                    Some(&quote! { __reg }),
                    &w_bit,
                )?;
                quote! {
                    let __rex2 = __reg >= 16;
                    if __rex2 { #push } else { #legacy }
                }
            } else {
                legacy
            };
            stmts.push(quote! {
                let __reg = #reg0;
                #rex_emit
            });
            if let Some(esc) = &info.form.escape {
                let m0_only = ctx.egpr && esc.len() == 1;
                for e in esc {
                    if m0_only {
                        stmts.push(quote! { if !__rex2 { __bytes.push(#e as u8); } });
                    } else {
                        stmts.push(quote! { __bytes.push(#e as u8); });
                    }
                }
            }
            stmts.push(quote! { __bytes.push((#base | (__reg & 7)) as u8); });
            if ctx.imm_bytes > 0 {
                let imm_fid = info
                    .operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Imm)
                    .map(|(_, fid, _, _)| fid.clone())
                    .ok_or_else(|| {
                        format!(
                            "[inst.{}]: form imm requires an imm operand",
                            info.inst.name
                        )
                    })?;
                let le_bytes = match ctx.imm_bytes {
                    1 => quote! { (*#imm_fid as u8).to_le_bytes().to_vec() },
                    2 => quote! { (*#imm_fid as u16).to_le_bytes().to_vec() },
                    4 => quote! { (*#imm_fid as u32).to_le_bytes().to_vec() },
                    8 => quote! { (*#imm_fid as u64).to_le_bytes().to_vec() },
                    n => return Err(format!("unsupported imm width {n} bytes")),
                };
                stmts.push(quote! { __bytes.extend_from_slice(&#le_bytes); });
            }
        } else if let Some(evex) = &ctx.evex {
            // EVEX（AVX-512）：62 + P0/P1/P2 + opcode + ModRM（reg-reg / 内存）。
            let reg = ctx.reg_expr.as_ref().unwrap();
            let rm = ctx.rm_expr.as_ref().unwrap();
            let vopcode = info.inst.opcode.unwrap();
            let map = &evex.map_expr;
            let pp = &evex.pp_expr;
            let w = &evex.w_expr;
            let l_val = evex.l_val;
            let b_val = evex.b_val;
            let z_val = evex.z_val;
            let aaa_expr: TokenStream = match &evex.aaa_expr {
                Some(e) => e.clone(),
                None => quote! { 0u8 },
            };
            let scale = evex.disp_scale as i64;
            let has_src = evex.has_src;
            let is_mem = ctx.modrm.map(|k| k.is_mem()).unwrap_or(false);
            // 内存：MemRef 操作数 fid（SIB index/scale 用）
            let mem_fid = if ctx.modrm.map(|m| m.memref).unwrap_or(false) {
                info.operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Mem)
                    .map(|(_, fid, _, _)| fid.clone())
            } else {
                None
            };
            let idx_bind: TokenStream = if let Some(mf) = &mem_fid {
                let idx = encoded_index(mf);
                quote! {
                    let __idx = #idx as u8;
                    let __sc: u8 = match #mf.scale {
                        2 => 1, 4 => 2, 8 => 3, _ => 0,
                    };
                }
            } else {
                quote! { let __idx: u8 = 4; let __sc: u8 = 0; }
            };
            // EVEX P0 的 X' 位：内存形式 = SIB index bit3（无索引 → 1）；
            // 寄存器直寻址 = rm bit4（ModRM.rm 的第 5 位，ZMM16-31 全靠它）。
            let x_expr: TokenStream = if is_mem {
                quote! { if (__idx & 8) != 0 { 0u8 } else { 1u8 } }
            } else {
                quote! { if (__rm & 16) != 0 { 0u8 } else { 1u8 } }
            };
            // vvvv = 既非 reg 也非 rm 的那个操作数（v14 的 rr → 2、rr_src2 → 1）
            let vv_idx = ctx
                .modrm
                .and_then(|m| {
                    (0..info.operands.len()).find(|i| {
                        Some(*i) != m.reg
                            && Some(*i) != m.rm
                            && info.operands[*i].2.kind == OperandKind::Reg
                            && !info.operands[*i]
                                .2
                                .class
                                .is_some_and(|c| matches!(c, RegClass::KReg(_)))
                    })
                })
                .unwrap_or(2);
            let vv_expr: TokenStream = if has_src {
                let vv_fid = encoded(&info.operands[vv_idx].1);
                quote! { (!(#vv_fid as u8 & 0x0F)) & 0x0F }
            } else {
                quote! { 0x0F }
            };
            // V' = ~(vvvv bit4)；无源 → 1
            let vp_expr: TokenStream = if has_src {
                let vv_fid = encoded(&info.operands[vv_idx].1);
                quote! { if (#vv_fid & 0x10) != 0 { 0u8 } else { 1u8 } }
            } else {
                quote! { 1u8 }
            };
            // ModRM 发射：reg-reg（mod=11）或内存（mod≠3 + 压缩位移 disp/scale）
            let modrm_emit: TokenStream = if is_mem {
                let force = mem_force_disp(model, info)?;
                let force_toks: Vec<TokenStream> = force.iter().map(|&b| quote! { #b }).collect();
                let disp = ctx.disp_expr.as_ref().unwrap();
                let abs = ctx.abs_expr.clone().unwrap_or_else(|| quote! { false });
                quote! {
                    let __disp = #disp;
                    let __abs = #abs;
                    const FORCE_DISP: &[u8] = &[#(#force_toks),*];
                    let __force = FORCE_DISP.contains(&(__rm as u8));
                    // 压缩位移：mod=1 的 disp8 = 实际位移/scale（须整除且缩放后
                    // 在 i8 范围）；mod=2 的 disp32 不缩放（x86 EVEX 规则）。
                    // 无基址形态固定 mod=00 + SIB.base=101 + **不缩放**的 disp32。
                    let __mod: u8 = if __abs {
                        0
                    } else if __disp == 0 && !__force {
                        0
                    } else if __disp % #scale == 0
                        && (-128i64 <= __disp / (#scale as i64)
                            && __disp / (#scale as i64) <= 127i64)
                    {
                        1
                    } else {
                        2
                    };
                    let __sib = __abs || (__rm & 7) == 4 || __idx != 4;
                    if __sib {
                        __bytes.push((((__mod as u64) << 6) | ((__reg & 7) << 3) | 4) as u8);
                        __bytes.push((((__sc as u64) << 6)
                            | (((__idx & 7) as u64) << 3) | (__rm & 7)) as u8);
                    } else {
                        __bytes.push((((__mod as u64) << 6) | ((__reg & 7) << 3) | (__rm & 7)) as u8);
                    }
                    if __mod == 1 {
                        __bytes.push((__disp / (#scale as i64)) as u8);
                    } else if __mod == 2 || __abs {
                        __bytes.extend_from_slice(&(__disp as u32).to_le_bytes());
                    }
                }
            } else {
                quote! { __bytes.push(((3u64 << 6) | ((__reg & 7) << 3) | (__rm & 7)) as u8); }
            };
            // EGPR **地址**寄存器：VEX/EVEX 的 B/X 只有 4 位（APX 的 EVEX 扩展 B4/X4
            // 本实现没做），索引 ≥16 会被**静默截断**成低位 ⇒ 编码期 fail-closed。
            // （寄存器操作数装 EGPR 的谱在 `vlen_ctx` 就已经报错了，走到这里的
            //  `ctx.egpr` 只可能是地址类。）
            let addr_guard: TokenStream = if ctx.egpr {
                let msg = format!(
                    "{}: EVEX 前缀表达不了 EGPR 地址寄存器（base={{}} index={{}}）——地址只能是 r0..r15",
                    info.inst.name
                );
                let lit = proc_macro2::Literal::string(&msg);
                quote! {
                    if __rm >= 16 || (__idx as u64) >= 16 {
                        return Err(format!(#lit, __rm, __idx));
                    }
                }
            } else {
                quote! {}
            };
            stmts.push(quote! {
                let __reg = #reg;
                let __rm = #rm;
                #idx_bind
                #addr_guard
                __bytes.push(0x62u8);
                // P0: R'(7) X'(6) B'(5) R(4) 0(3) 0(2) mm(1-0)（各位取反存储）
                //   reg：R = reg bit3、R' = reg bit4；
                //   rm ：B' = rm bit3；**X' 在寄存器直寻址（mod=11）下兼作 rm bit4**
                //        （AVX-512：ModRM.rm 的 5 位 = X'B'rm[2:0]），内存形式下 X' 仍是
                //        SIB index bit3（无索引 → 1）。这一位曾是**静默丢弃**：ZMM16-31
                //        编出来会变成 ZMM0-15（v18 S6 生成自测的高编号寄存器视图抓到）。
                let __b: u8 = if (__rm & 8) != 0 { 0 } else { 1 };
                let __x: u8 = #x_expr;
                let __r: u8 = if (__reg & 8) != 0 { 0 } else { 1 };
                let __r4: u8 = if (__reg & 16) != 0 { 0 } else { 1 };
                __bytes.push(((__r << 7) | (__x << 6) | (__b << 5) | (__r4 << 4)
                    | ((#map as u8) & 0x3)) as u8);
                // P1: W(7) vvvv(6-3) 1(2) pp(1-0)
                let __w = #w;
                let __vvvv: u8 = #vv_expr;
                __bytes.push((((__w as u8) << 7) | (__vvvv << 3) | (1u8 << 2)
                    | (#pp as u8 & 0x3)) as u8);
                // P2: z(7) L'L(6-5) b(4) V'(3) aaa(2-0)——z 零掩码 / aaa 掩码索引
                let __vp: u8 = #vp_expr;
                let __aaa: u8 = #aaa_expr;
                __bytes.push((((#z_val as u8) << 7) | ((#l_val as u8) << 5)
                    | ((#b_val as u8) << 4) | (__vp << 3) | (__aaa & 7)) as u8);
                __bytes.push(#vopcode as u8);
                #modrm_emit
            });
            // 尾部立即数（EVEX imm8 等）
            if ctx.imm_bytes > 0 {
                let imm_fid = info
                    .operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Imm)
                    .map(|(_, fid, _, _)| fid.clone())
                    .ok_or_else(|| {
                        format!(
                            "[inst.{}]: form imm requires an imm operand",
                            info.inst.name
                        )
                    })?;
                let le_bytes = match ctx.imm_bytes {
                    1 => quote! { (*#imm_fid as u8).to_le_bytes().to_vec() },
                    2 => quote! { (*#imm_fid as u16).to_le_bytes().to_vec() },
                    4 => quote! { (*#imm_fid as u32).to_le_bytes().to_vec() },
                    8 => quote! { (*#imm_fid as u64).to_le_bytes().to_vec() },
                    n => return Err(format!("unsupported imm width {n} bytes")),
                };
                stmts.push(quote! { __bytes.extend_from_slice(&#le_bytes); });
            }
        } else if let Some(vex) = &ctx.vex {
            let reg = ctx.reg_expr.as_ref().unwrap();
            let rm = ctx.rm_expr.as_ref().unwrap();
            // VEX 内存（rm_memref）：MemRef 操作数 fid（SIB index/scale 用）。
            let vex_mem_fid = if ctx.modrm.map(|m| m.memref).unwrap_or(false) {
                info.operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Mem)
                    .map(|(_, fid, _, _)| fid.clone())
            } else {
                None
            };
            let vex_idx_bind: TokenStream = if let Some(mf) = &vex_mem_fid {
                let idx = encoded_index(mf);
                quote! {
                    let __idx = #idx as u8;
                    let __sc: u8 = match #mf.scale {
                        2 => 1, 4 => 2, 8 => 3, _ => 0,
                    };
                }
            } else {
                quote! { let __idx: u8 = 4; let __sc: u8 = 0; }
            };
            let vopcode = info.inst.opcode.unwrap();
            let map = &vex.map_expr;
            let pp = &vex.pp_expr;
            let w = &vex.w_expr;
            let l = &vex.l_expr;
            let has_src = vex.has_src;
            // vvvv 源：rr_src2（VINSERTF128 等）→ ~op1（src1）；其余 → ~op2（src2）。
            // x86：VINSERTF128 的 vvvv=~src1、VADDPS 的 vvvv=~src2。
            // vvvv = 既非 reg 也非 rm 的那个操作数（v14 的 rr → 2、rr_src2 → 1）
            let vv_idx = ctx
                .modrm
                .and_then(|m| {
                    (0..info.operands.len()).find(|i| {
                        Some(*i) != m.reg
                            && Some(*i) != m.rm
                            && info.operands[*i].2.kind == OperandKind::Reg
                            && !info.operands[*i]
                                .2
                                .class
                                .is_some_and(|c| matches!(c, RegClass::KReg(_)))
                    })
                })
                .unwrap_or(2);
            let vv_expr: TokenStream = if has_src {
                let vv_fid = encoded(&info.operands[vv_idx].1);
                quote! { (!(#vv_fid as u8 & 0x0F)) & 0x0F }
            } else {
                quote! { 0x0F }
            };
            // VEX 内存形式（mod≠3）：base=rm，mod/disp 与 SIB 逻辑与非 VEX 内存**同一份**
            //（`gen_mem_modrm`，v20 V10 起不再各写一遍）。
            let mem_emit: TokenStream = if ctx.modrm.map(|k| k.is_mem()).unwrap_or(false) {
                let force = mem_force_disp(model, info)?;
                let force_toks: Vec<TokenStream> = force.iter().map(|&b| quote! { #b }).collect();
                let disp = ctx.disp_expr.as_ref().unwrap();
                let abs = ctx.abs_expr.clone().unwrap_or_else(|| quote! { false });
                gen_mem_modrm(disp, &force_toks, &abs)
            } else {
                quote! { __bytes.push(((3u64 << 6) | ((__reg & 7) << 3) | (__rm & 7)) as u8); }
            };
            // EGPR **地址**寄存器：VEX 的 B/X 只有 4 位，索引 ≥16 会静默截断 ⇒ fail-closed。
            let addr_guard: TokenStream = if ctx.egpr {
                let msg = format!(
                    "{}: VEX 前缀表达不了 EGPR 地址寄存器（base={{}} index={{}}）——地址只能是 r0..r15",
                    info.inst.name
                );
                let lit = proc_macro2::Literal::string(&msg);
                quote! {
                    if __rm >= 16 || (__idx as u64) >= 16 {
                        return Err(format!(#lit, __rm, __idx));
                    }
                }
            } else {
                quote! {}
            };
            stmts.push(quote! {
                let __reg = #reg;
                let __rm = #rm;
                #vex_idx_bind
                #addr_guard
                __bytes.push(0xC4u8);
                let __b: u8 = if (__rm & 8) != 0 { 0 } else { 1 };
                let __x: u8 = if (__idx & 8) != 0 { 0 } else { 1 };
                let __r: u8 = if (__reg & 8) != 0 { 0 } else { 1 };
                __bytes.push(((__r << 7) | (__x << 6) | (__b << 5) | ((#map as u8) & 0x1F)) as u8);
                let __w = #w;
                let __vvvv: u8 = #vv_expr;
                __bytes.push((((__w as u8) << 7) | (__vvvv << 3)
                    | ((#l as u8 & 0x1) << 2) | (#pp as u8 & 0x3)) as u8);
                __bytes.push(#vopcode as u8);
                #mem_emit
            });
            // 尾部立即数（VEX imm8 等）
            if ctx.imm_bytes > 0 {
                let imm_fid = info
                    .operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Imm)
                    .map(|(_, fid, _, _)| fid.clone())
                    .ok_or_else(|| {
                        format!(
                            "[inst.{}]: form imm requires an imm operand",
                            info.inst.name
                        )
                    })?;
                let le_bytes = match ctx.imm_bytes {
                    1 => quote! { (*#imm_fid as u8).to_le_bytes().to_vec() },
                    2 => quote! { (*#imm_fid as u16).to_le_bytes().to_vec() },
                    4 => quote! { (*#imm_fid as u32).to_le_bytes().to_vec() },
                    8 => quote! { (*#imm_fid as u64).to_le_bytes().to_vec() },
                    n => return Err(format!("unsupported imm width {n} bytes")),
                };
                stmts.push(quote! { __bytes.extend_from_slice(&#le_bytes); });
            }
        } else if ctx.modrm.is_none() {
            // 无 ModRM 的变长形式（JMP/CALL rel32、RET、CQO 等）：
            // [REX.W] + prefix + escape + opcode + imm。
            if ctx.rex_w_always {
                stmts.push(rex_push(model, quote! { 8u8 })?);
            }
            if let Some(esc) = &info.form.escape {
                for e in esc {
                    stmts.push(quote! { __bytes.push(#e as u8); });
                }
            }
            let opcode = info.inst.opcode.unwrap();
            if let Some((_, cond_fid, _, _)) = info
                .operands
                .iter()
                .find(|(_, _, s, _)| s.kind == OperandKind::Cond)
            {
                stmts.push(quote! { __bytes.push((#opcode | (CondEnc::enc(*#cond_fid) as u64 & 0xF)) as u8); });
            } else {
                stmts.push(quote! { __bytes.push(#opcode as u8); });
            }
            // 固定 ModRM 字节（无操作数指令：MFENCE 0F AE F0）
            if let Some(fm) = ctx.modrm_fixed {
                stmts.push(quote! { __bytes.push(#fm as u8); });
            }
            // 尾部立即数（form.imm：rel32 等）
            if ctx.imm_bytes > 0 {
                let imm_fid = info
                    .operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Imm || s.kind == OperandKind::Label)
                    .map(|(_, fid, _, _)| fid.clone())
                    .ok_or_else(|| {
                        format!(
                            "[inst.{}]: form imm requires an imm/label operand",
                            info.inst.name
                        )
                    })?;
                let le_bytes = match ctx.imm_bytes {
                    1 => quote! { (*#imm_fid as u8).to_le_bytes().to_vec() },
                    2 => quote! { (*#imm_fid as u16).to_le_bytes().to_vec() },
                    4 => quote! { (*#imm_fid as u32).to_le_bytes().to_vec() },
                    8 => quote! { (*#imm_fid as u64).to_le_bytes().to_vec() },
                    n => return Err(format!("unsupported imm width {n} bytes")),
                };
                stmts.push(quote! { __bytes.extend_from_slice(&#le_bytes); });
            }
        } else if let Some(modrm) = ctx.modrm {
            let reg = ctx.reg_expr.as_ref().unwrap();
            let rm = ctx.rm_expr.as_ref().unwrap();
            // MemRefOp 形式的 MemRef 操作数 fid（SIB index/scale 用）。
            let mem_fid = if modrm.memref {
                info.operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Mem)
                    .map(|(_, fid, _, _)| fid.clone())
            } else {
                None
            };
            let rex_w = &ctx.rex_w_expr;
            // REX 发出条件：有 opsize → opsize==64 或扩展寄存器；无 opsize（SSE）→
            // rex_w 显式（ROUNDSD 等 w=1 恒需 REX.W）或扩展寄存器。
            // 8 位寄存器索引 4-7（spl/bpl/sil/dil）无 REX 编码为 ah/ch/dh/bh → 强制 REX。
            // SIB index 高半（R12 索引）→ REX.X。
            let rex_cond = if ctx.has_opsize {
                let b8 = if ctx.reg_is_byte || ctx.rm_is_byte {
                    quote! { || (#reg & 7) >= 4 || (#rm & 7) >= 4 }
                } else {
                    quote! {}
                };
                quote! { __opsize == 8 || (#reg & 8) != 0 || (#rm & 8) != 0 #b8 || (__idx & 8) != 0 }
            } else {
                let b8 = if ctx.reg_is_byte || ctx.rm_is_byte {
                    quote! { || (#reg & 7) >= 4 || (#rm & 7) >= 4 }
                } else {
                    quote! {}
                };
                quote! { __rex_w != 0 || (#reg & 8) != 0 || (#rm & 8) != 0 #b8 || (__idx & 8) != 0 }
            };
            // SIB index/scale 绑定（MemRefOp：来自 MemRef.index/scale；其余：无索引）
            let idx_bind: TokenStream = if let Some(mf) = &mem_fid {
                let idx = encoded_index(mf);
                quote! {
                    let __idx = #idx as u8;
                    let __sc: u8 = match #mf.scale {
                        2 => 1, 4 => 2, 8 => 3, _ => 0,
                    };
                }
            } else {
                quote! {
                    let __idx: u8 = 4;
                    let __sc: u8 = 0;
                }
            };
            // REX 发射：有 EGPR 能力时先看要不要 REX2（5 位字段），否则老路。
            let rex_legacy = rex_push(
                model,
                quote! {
                    ((__rex_w << 3)
                        | ((__reg >> 3) & 1) << 2 | (((__idx as u64) >> 3) & 1) << 1
                        | ((__rm >> 3) & 1))
                },
            )?;
            let rex_emit: TokenStream = if ctx.egpr {
                let push = gen_rex2_push(
                    model,
                    m0,
                    &quote! { __reg },
                    Some(&quote! { __idx as u64 }),
                    Some(&quote! { __rm }),
                    &quote! { __rex_w },
                )?;
                quote! {
                    let __rex2 = __reg >= 16 || (__idx as u64) >= 16 || __rm >= 16;
                    if __rex2 { #push } else if #rex_cond { #rex_legacy }
                }
            } else {
                quote! { if #rex_cond { #rex_legacy } }
            };
            stmts.push(quote! {
                let __reg = #reg;
                let __rm = #rm;
                #idx_bind
                let __rex_w = #rex_w;
                #rex_emit
            });
            // escape + opcode（cond 操作数 → opcode 低 4 位：JCC/SETCC/CMOVCC）
            if let Some(esc) = &info.form.escape {
                // REX2 的 M0 位**取代** `0F` 字节：走 REX2 时不许再发它。
                let m0_only = ctx.egpr && esc.len() == 1;
                for e in esc {
                    if m0_only {
                        stmts.push(quote! { if !__rex2 { __bytes.push(#e as u8); } });
                    } else {
                        stmts.push(quote! { __bytes.push(#e as u8); });
                    }
                }
            }
            let opcode = info.inst.opcode.unwrap();
            if let Some((_, cond_fid, _, _)) = info
                .operands
                .iter()
                .find(|(_, _, s, _)| s.kind == OperandKind::Cond)
            {
                stmts.push(quote! { __bytes.push((#opcode | (CondEnc::enc(*#cond_fid) as u64 & 0xF)) as u8); });
            } else {
                stmts.push(quote! { __bytes.push(#opcode as u8); });
            }
            // ModRM：mod=11（rr/ext）或内存（rm_mem/rm_memref）
            if modrm.is_mem() {
                let force = mem_force_disp(model, info)?;
                let force_toks: Vec<TokenStream> = force.iter().map(|&b| quote! { #b }).collect();
                let disp = ctx.disp_expr.as_ref().unwrap();
                let abs = ctx.abs_expr.clone().unwrap_or_else(|| quote! { false });
                stmts.push(gen_mem_modrm(disp, &force_toks, &abs));
            } else {
                let mode = modrm.fixed_address.map_or(3, |(mode, _)| mode);
                stmts.push(quote! {
                    __bytes.push(((#mode << 6) | ((__reg & 7) << 3) | (__rm & 7)) as u8);
                });
            }
            // 尾部立即数（form.imm）
            if ctx.imm_bytes > 0 {
                let imm_fid = info
                    .operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Imm)
                    .map(|(_, fid, _, _)| fid.clone())
                    .ok_or_else(|| {
                        format!(
                            "[inst.{}]: form imm requires an imm operand",
                            info.inst.name
                        )
                    })?;
                let le_bytes = match ctx.imm_bytes {
                    1 => quote! { (*#imm_fid as u8).to_le_bytes().to_vec() },
                    2 => quote! { (*#imm_fid as u16).to_le_bytes().to_vec() },
                    4 => quote! { (*#imm_fid as u32).to_le_bytes().to_vec() },
                    8 => quote! { (*#imm_fid as u64).to_le_bytes().to_vec() },
                    n => return Err(format!("unsupported imm width {n} bytes")),
                };
                stmts.push(quote! { __bytes.extend_from_slice(&#le_bytes); });
            }
        }
        let pat = if info.operands.is_empty() {
            quote! { Inst::#vn }
        } else {
            let ids: Vec<_> = info
                .operands
                .iter()
                .map(|(_, fid, _, _)| fid.clone())
                .collect();
            quote! { Inst::#vn { #(#ids),* } }
        };
        arms.push(quote! {
            #pat => {
                let mut __bytes: Vec<u8> = Vec::new();
                #(#stmts)*
                Ok(__bytes)
            }
        });
    }
    Ok(quote! {
        #sequence_encoding
        /// 编码单条指令为字节序列（变长 ISA）。
        pub fn encode(inst: &Inst) -> Result<Vec<u8>, String> {
            match inst {
                #(#arms,)*
                Inst::Raw(bytes) => Ok(bytes.clone()),
                Inst::FixedSequence(sequence) => {
                    let mut bytes = Vec::new();
                    for child in __resolve_sequence(sequence, encode)? { bytes.extend(encode(&child)?); }
                    Ok(bytes)
                },
            }
        }
    })
}

/// `+r` 形式解码 arm：REX 扫描后 [escape] `opcode_reg|reg&7` [imm]。
fn gen_vlen_opcode_reg_decode_arm(
    info: &InstInfo,
    ctx: &VlenCtx,
    base: u64,
    endian: Endian,
) -> Result<TokenStream, String> {
    let vn = &info.vn;
    let imm_bytes = ctx.imm_bytes;
    let mut off = 0usize;
    let mut conds: Vec<TokenStream> = Vec::new();
    if let Some(esc) = &info.form.escape {
        for e in esc {
            conds.push(quote! { bytes[__o + #off] == #e as u8 });
            off += 1;
        }
    }
    // opcode 高 5 位匹配（低 3 位 = reg）
    conds.push(quote! { (bytes[__o + #off] & 0xF8) == ((#base & 0xF8) as u8) });
    let opcode_off = off;
    let total = off + 1 + imm_bytes;
    // 字段提取：op0 = reg（opcode&7 | REX.B<<3）；后续 imm 操作数
    let mut binds: Vec<TokenStream> = Vec::new();
    let mut ctor_fields: Vec<TokenStream> = Vec::new();
    for (i, (_, fid, slot, _)) in info.operands.iter().enumerate() {
        let expr: TokenStream = match slot.kind {
            OperandKind::Reg if i == 0 => field_ctor_expr_view(
                slot,
                quote! { ((bytes[__o + #opcode_off] & 7) as u32) | __rex_b },
                ctx.reg_view.first().copied().flatten(),
            ),
            OperandKind::Imm => {
                let raw = imm_read_ts(opcode_off + 1, imm_bytes, endian);
                let signed = slot.signed.unwrap_or(false);
                let w = slot.width.unwrap_or(64);
                if signed {
                    sign_extend_ts(raw, w)
                } else {
                    quote! { #raw as i64 }
                }
            }
            _ => {
                return Err(format!(
                    "[inst.{}]: +r operand {i} kind {:?} unsupported",
                    info.inst.name, slot.kind
                ));
            }
        };
        binds.push(quote! { let #fid = #expr; });
        ctor_fields.push(quote! { #fid });
    }
    let ctor = if info.operands.is_empty() {
        quote! { Inst::#vn }
    } else {
        quote! { Inst::#vn { #(#ctor_fields),* } }
    };
    let cond = if conds.is_empty() {
        quote! { true }
    } else {
        quote! { #(#conds)&&* }
    };
    Ok(quote! {
        if __o + #total <= bytes.len() && #cond {
            if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                return Some((inst, __o + #total - __virt));
            }
        }
    })
}

/// VEX 解码 arm：C4 + vex2/vex3（map/pp/w/l guard）→ opcode → ModRM（mod=11）。
fn gen_vlen_vex_decode_arm(
    model: &IsaModel,
    info: &InstInfo,
    ctx: &VlenCtx,
    endian: Endian,
) -> Result<TokenStream, String> {
    let vn = &info.vn;
    let vex = ctx.vex.as_ref().unwrap();
    let opcode = info.inst.opcode.unwrap();
    let imm_bytes = ctx.imm_bytes;
    let total = 5 + imm_bytes;
    let is_mem = ctx.modrm.map(|k| k.is_mem()).unwrap_or(false);
    // vex guard 常量：数字或 fields.vex_*（与 encode 的 vs_value 一致）
    let vex_val = |vs_key: &str, field_key: &str| -> u64 {
        match vs_value(info.form.vex.as_ref().unwrap(), vs_key) {
            Some(v) => v,
            None => info
                .inst
                .fields
                .as_ref()
                .and_then(|f| f.get(field_key))
                .copied()
                .unwrap_or(0),
        }
    };
    let map_v = vex_val("map", "vex_map");
    let pp_v = vex_val("pp", "vex_pp");
    let w_v = vex_val("w", "vex_w");
    let l_v = vex_val("l", "vex_l");
    let has_src = vex.has_src;
    // 字段提取：reg=op0（R 来自 vex2）、rm=op1（B 来自 vex2）、vvvv=op2（有源）。
    // rr_src2（VINSERTF128）：rm=op2（B）、vvvv=op1。
    // 内存形式（rm_memref）：op0=reg、op1=MemRef（base=rm|B、disp）。
    // 字段提取由**解析后的 modrm 索引**推出：i == reg → reg 字段（R 来自 vex2）、
    // i == rm → rm 字段（B 来自 vex2；内存形式则是 base/MemRef）、其余 → vvvv。
    // 这套推导同时覆盖 v14 的 rr（reg=0/rm=1/vvvv=2）与 rr_src2（rm=2/vvvv=1）。
    let mm = ctx
        .modrm
        .ok_or_else(|| format!("[inst.{}]: VEX form 需要 modrm 映射", info.inst.name))?;
    let mut binds: Vec<TokenStream> = Vec::new();
    let mut ctor_fields: Vec<TokenStream> = Vec::new();
    for (i, (_, fid, slot, _)) in info.operands.iter().enumerate() {
        let expr: TokenStream = match slot.kind {
            OperandKind::Reg => {
                if Some(i) == mm.reg {
                    field_ctor_expr(slot, quote! { ((__modrm >> 3) & 7) as u32 | (__r << 3) })
                } else if Some(i) == mm.rm {
                    if is_mem {
                        // 内存形式而 rm 槽是 **reg 类**——v15 合法形态（"rm = [名]
                        // 指向 reg 槽 = 仅基址 [base]、disp 恒 0"，见 Modrm::resolve
                        // 与编码侧 `modrm.mem && !memref` 分支）。base 取
                        // ModRM.rm + B（SIB 在场时 __base 已按 SIB.base 重算）。
                        let decoded = register_encoding::decode_class(
                            slot,
                            quote! { __base },
                            quote! { __acl },
                        );
                        quote! { (#decoded)? }
                    } else {
                        field_ctor_expr(slot, quote! { (__modrm & 7) as u32 | (__b << 3) })
                    }
                } else if has_src {
                    field_ctor_expr(slot, quote! { __vvvv as u32 })
                } else {
                    return Err(format!(
                        "[inst.{}]: VEX reg 操作数 {i} 既非 reg/rm 也无 vvvv 可用",
                        info.inst.name
                    ));
                }
            }
            OperandKind::Mem => {
                if !is_mem {
                    return Err(format!(
                        "[inst.{}]: VEX mem operand {i} requires a mem modrm form",
                        info.inst.name
                    ));
                }
                memory_value(slot)
            }
            OperandKind::Imm => {
                let raw = if is_mem {
                    memory_immediate(imm_bytes, endian)
                } else {
                    imm_read_ts(5, imm_bytes, endian)
                };
                let signed = slot.signed.unwrap_or(false);
                let w = slot.width.unwrap_or(32);
                if signed {
                    sign_extend_ts(raw, w)
                } else {
                    quote! { #raw as i64 }
                }
            }
            _ => {
                return Err(format!(
                    "[inst.{}]: VEX operand kind {:?} unsupported",
                    info.inst.name, slot.kind
                ));
            }
        };
        binds.push(quote! { let #fid = #expr; });
        ctor_fields.push(quote! { #fid });
    }
    let ctor = if info.operands.is_empty() {
        quote! { Inst::#vn }
    } else {
        quote! { Inst::#vn { #(#ctor_fields),* } }
    };
    // 寄存器形式（mod=11）与内存形式（mod≠3）共用 vex guard；长度不同。
    let mem_decode = gen_mem_decode(
        model,
        &quote! { __b << 3 },
        &quote! { __x << 3 },
        true,
        None,
    );
    let body: TokenStream = if is_mem {
        quote! {
            let __modrm = bytes[__o + 4];
            let __mod = __modrm >> 6;
            if __mod != 3 && !(__mod == 0 && (__modrm & 7) == 5) {
                let __r: u32 = ((!((__vex2 >> 7) & 1)) & 1) as u32;
                let __b: u32 = ((!((__vex2 >> 5) & 1)) & 1) as u32;
                let __x: u32 = ((!((__vex2 >> 6) & 1)) & 1) as u32;
                let __vvvv: u32 = ((!((__vex3 >> 3) & 0xF)) & 0xF) as u32;
                let mut __o2 = __o + 5;
                #mem_decode
                if __sib_ok && __disp_ok {
                    if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                        return Some((inst, __o2 + #imm_bytes - __virt));
                    }
                }
            }
        }
    } else {
        quote! {
            let __modrm = bytes[__o + 4];
            if (__modrm >> 6) == 3 {
                let __r: u32 = ((!((__vex2 >> 7) & 1)) & 1) as u32;
                let __b: u32 = ((!((__vex2 >> 5) & 1)) & 1) as u32;
                let __vvvv: u32 = ((!((__vex3 >> 3) & 0xF)) & 0xF) as u32;
                if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                    return Some((inst, __o + #total - __virt));
                }
            }
        }
    };
    Ok(quote! {
        if __o + #total <= bytes.len() && bytes[__o] == 0xC4 {
            let __vex2 = bytes[__o + 1];
            let __vex3 = bytes[__o + 2];
            if ((__vex2 & 0x1F) as u64) == #map_v
                && ((__vex3 & 0x3) as u64) == #pp_v
                && (((__vex3 >> 7) & 1) as u64) == #w_v
                && (((__vex3 >> 2) & 1) as u64) == #l_v
                && bytes[__o + 3] == #opcode as u8
            {
                #body
            }
        }
    })
}

// ─────────────────── 变长 decode：字节前缀决策树 ───────────────────

/// EVEX 解码 arm：62 + P0/P1/P2（mm/pp/W/L'L/aaa guard）+ opcode + ModRM（mod=11）。
fn gen_vlen_evex_decode_arm(
    model: &IsaModel,
    info: &InstInfo,
    ctx: &VlenCtx,
    endian: Endian,
) -> Result<TokenStream, String> {
    let vn = &info.vn;
    let evex = ctx.evex.as_ref().unwrap();
    let opcode = info.inst.opcode.unwrap();
    let imm_bytes = ctx.imm_bytes;
    let total = 6 + imm_bytes;
    let vex_val = |vs_key: &str, field_key: &str| -> u64 {
        match vs_value(info.form.evex.as_ref().unwrap(), vs_key) {
            Some(v) => v,
            None => info
                .inst
                .fields
                .as_ref()
                .and_then(|f| f.get(field_key))
                .copied()
                .unwrap_or(0),
        }
    };
    let map_v = vex_val("map", "evex_map");
    let pp_v = vex_val("pp", "evex_pp");
    let w_v = vex_val("w", "evex_w");
    let l_v = evex.l_val;
    let b_v = evex.b_val;
    let scale = evex.disp_scale;
    let has_src = evex.has_src;
    let is_mem = ctx.modrm.map(|k| k.is_mem()).unwrap_or(false);

    // 是否有 opmask 操作数（kreg 类槽）：有 → 不要求 aaa==0，且提取 __aaa
    let has_mask = info.operands.iter().any(|(_, _, s, _)| {
        s.kind == OperandKind::Reg
            && s.class
                .as_ref()
                .is_some_and(|c| matches!(c, RegClass::KReg(_)))
    });
    // 零掩码 z 位（仅掩码形式语义化；无掩码时 z 必须为 0）
    let z_v = evex.z_val;
    // aaa guard：无掩码操作数 → 要求 aaa==0；有 → 不检查（接受 k0-k7）
    let aaa_guard: TokenStream = if has_mask {
        quote! { true }
    } else {
        quote! { ((__p2 as u64) & 0x7) == 0 }
    };
    // z guard：指令声明 z=1 → 要求 P2 z 位为 1；否则要求为 0（z 位与掩码
    // 形式绑定，由指令声明决定，避免 decode 歧义）。
    let z_guard: TokenStream = if z_v == 1 {
        quote! { ((((__p2 as u64) >> 7) & 1) == 1) }
    } else {
        quote! { ((((__p2 as u64) >> 7) & 1) == 0) }
    };
    let mut binds: Vec<TokenStream> = Vec::new();
    let mut ctor_fields: Vec<TokenStream> = Vec::new();
    for (i, (_, fid, slot, _)) in info.operands.iter().enumerate() {
        let expr: TokenStream = match slot.kind {
            OperandKind::Reg
                if slot
                    .class
                    .as_ref()
                    .is_some_and(|c| matches!(c, RegClass::KReg(_))) =>
            {
                // opmask 掩码寄存器：取自 P2 的 aaa（bit2-0）
                field_ctor_expr(slot, quote! { __aaa as u32 })
            }
            OperandKind::Reg => {
                // 同编码侧的索引推导（EVEX：reg 字段额外带 R'=__r4）
                let mm = ctx.modrm.ok_or_else(|| {
                    format!("[inst.{}]: EVEX form 需要 modrm 映射", info.inst.name)
                })?;
                if Some(i) == mm.reg {
                    field_ctor_expr(
                        slot,
                        quote! { ((__modrm >> 3) & 7) as u32 | (__r << 3) | (__r4 << 4) },
                    )
                } else if Some(i) == mm.rm {
                    if is_mem {
                        // 同 VEX：rm 槽为 reg 类 = 仅基址 [base]（v15 合法形态）
                        let decoded = register_encoding::decode_class(
                            slot,
                            quote! { __base },
                            quote! { __acl },
                        );
                        quote! { (#decoded)? }
                    } else {
                        // ModRM.rm 的 5 位 = X'B'rm[2:0]（ZMM16-31 用 X'）。
                        field_ctor_expr(
                            slot,
                            quote! { (__modrm & 7) as u32 | (__b << 3) | (__x << 4) },
                        )
                    }
                } else if has_src {
                    field_ctor_expr(slot, quote! { __vvvv as u32 })
                } else {
                    return Err(format!(
                        "[inst.{}]: EVEX reg 操作数 {i} 既非 reg/rm 也无 vvvv 可用",
                        info.inst.name
                    ));
                }
            }
            OperandKind::Mem => memory_value(slot),
            OperandKind::Imm => {
                let raw = if is_mem {
                    memory_immediate(imm_bytes, endian)
                } else {
                    imm_read_ts(6, imm_bytes, endian)
                };
                let signed = slot.signed.unwrap_or(false);
                let w = slot.width.unwrap_or(32);
                if signed {
                    sign_extend_ts(raw, w)
                } else {
                    quote! { #raw as i64 }
                }
            }
            _ => {
                return Err(format!(
                    "[inst.{}]: EVEX operand kind {:?} unsupported",
                    info.inst.name, slot.kind
                ));
            }
        };
        binds.push(quote! { let #fid = #expr; });
        ctor_fields.push(quote! { #fid });
    }
    let ctor = if info.operands.is_empty() {
        quote! { Inst::#vn }
    } else {
        quote! { Inst::#vn { #(#ctor_fields),* } }
    };
    // 寄存器形式（mod=11）与内存形式（mod≠3 + SIB + 压缩位移回乘 scale）
    let __scale_toks = quote! { #scale };
    let mem_decode = gen_mem_decode(
        model,
        // `gen_mem_decode` 收的是**已移位**的扩展值（0/8/…）——EVEX 也是 4 位地址字段。
        &quote! { __b << 3 },
        &quote! { __x << 3 },
        true,
        Some(&__scale_toks),
    );
    let body: TokenStream = if is_mem {
        quote! {
            let __modrm = bytes[__o + 5];
            let __mod = __modrm >> 6;
            if __mod != 3 && !(__mod == 0 && (__modrm & 7) == 5) {
                let __r: u32 = ((!((__p0 >> 7) & 1)) & 1) as u32;
                let __b: u32 = ((!((__p0 >> 5) & 1)) & 1) as u32;
                let __x: u32 = ((!((__p0 >> 6) & 1)) & 1) as u32;
                let __r4: u32 = ((!((__p0 >> 4) & 1)) & 1) as u32;
                let __vvvv: u32 = ((!(((__p1 >> 3) & 0xF) as u32)) & 0xF)
                    | (((!((__p2 >> 3) & 1)) & 1) as u32) << 4;
                let mut __o2 = __o + 6;
                #mem_decode
                if __sib_ok && __disp_ok {
                    if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                        return Some((inst, __o2 + #imm_bytes - __virt));
                    }
                }
            }
        }
    } else {
        quote! {
            let __modrm = bytes[__o + 5];
            if (__modrm >> 6) == 3 {
                let __r: u32 = ((!((__p0 >> 7) & 1)) & 1) as u32;
                let __b: u32 = ((!((__p0 >> 5) & 1)) & 1) as u32;
                // X' 在寄存器直寻址下是 ModRM.rm 的 bit4（ZMM16-31）。
                let __x: u32 = ((!((__p0 >> 6) & 1)) & 1) as u32;
                let __r4: u32 = ((!((__p0 >> 4) & 1)) & 1) as u32;
                let __vvvv: u32 = ((!(((__p1 >> 3) & 0xF) as u32)) & 0xF)
                    | (((!((__p2 >> 3) & 1)) & 1) as u32) << 4;
                if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                    return Some((inst, __o + #total - __virt));
                }
            }
        }
    };
    Ok(quote! {
        if __o + #total <= bytes.len() && bytes[__o] == 0x62 {
            let __p0 = bytes[__o + 1];
            let __p1 = bytes[__o + 2];
            let __p2 = bytes[__o + 3];
            let __aaa: u32 = (__p2 & 7) as u32;
            if (((__p0 as u64) & 0x3) == #map_v)
                && (((__p1 as u64) & 0x3) == #pp_v)
                && ((((__p1 as u64) >> 7) & 1) == #w_v)
                && ((((__p2 as u64) >> 5) & 0x3) == #l_v)
                && ((((__p2 as u64) >> 4) & 1) == #b_v)
                && #aaa_guard
                && #z_guard
                && bytes[__o + 4] == #opcode as u8
            {
                #body
            }
        }
    })
}

/// 一条解码指令的常数字节 key：`(mask, value)` 序列（隐式 byte offset = level 序号，
/// 相对 `__o`，即共享前缀扫描结束后的位置）。last 条目可带掩码（+r 低 3 位 / 条件码低 4 位）。
fn vlen_decode_key(info: &InstInfo, ctx: &VlenCtx) -> Vec<(u8, u8)> {
    // EVEX：62 前缀（P0/P1/P2/opcode guard 留在 arm 内）。
    if ctx.evex.is_some() {
        return vec![(0xFF, 0x62)];
    }
    // VEX：C4 前缀（vex2/3/opcode guard 留在 arm 内）。
    if ctx.vex.is_some() {
        return vec![(0xFF, 0xC4)];
    }
    // `+r` 形式：escape + opcode 高 5 位（低 3 位 = 寄存器）。
    if let Some(base) = ctx.opcode_reg {
        let mut key = Vec::new();
        if let Some(esc) = &info.form.escape {
            for e in esc {
                key.push((0xFF, *e));
            }
        }
        key.push((0xF8, (base as u8) & 0xF8));
        return key;
    }
    let mut key = Vec::new();
    if let Some(esc) = &info.form.escape {
        for e in esc {
            key.push((0xFF, *e));
        }
    }
    let opcode = info.inst.opcode.unwrap();
    if info
        .operands
        .iter()
        .any(|(_, _, s, _)| s.kind == OperandKind::Cond)
    {
        // 条件码在 opcode 低 4 位：key 匹配高 4 位（JCC/SETCC/CMOVCC）。
        key.push((0xF0, (opcode as u8) & 0xF0));
    } else {
        key.push((0xFF, opcode as u8));
    }
    // 固定 ModRM 字节（MFENCE 0F AE F0 等）：作为最后一个 key 字节。
    if let Some(fm) = ctx.modrm_fixed {
        key.push((0xFF, fm as u8));
    }
    key
}

/// 解码决策树节点：leaf 带一/多条 arm（同 key 的 opcode 家族，声明序），内部节点为 `(mask,value)` 边。
struct DecTrieNode {
    arms: Vec<TokenStream>,
    edges: Vec<(u8, u8, usize)>,
}

fn build_dec_trie(groups: &[(Vec<(u8, u8)>, TokenStream)]) -> Vec<DecTrieNode> {
    let mut nodes = vec![DecTrieNode {
        arms: Vec::new(),
        edges: Vec::new(),
    }];
    for (key, arm) in groups {
        let mut idx = 0usize;
        for (mask, value) in key {
            let found = nodes[idx]
                .edges
                .iter()
                .position(|(m, v, _)| *m == *mask && *v == *value);
            idx = if let Some(e) = found {
                nodes[idx].edges[e].2
            } else {
                let child = nodes.len();
                nodes.push(DecTrieNode {
                    arms: Vec::new(),
                    edges: Vec::new(),
                });
                nodes[idx].edges.push((*mask, *value, child));
                child
            };
        }
        nodes[idx].arms.push(arm.clone());
    }
    nodes
}

/// 同层分支的 (mask,value) 必须两两不相交，保证每个字节至多选择一个子节点。
/// 更长的常量键先匹配；其守卫不成立时才回退到当前节点的通用叶子。
fn check_dec_trie_overlaps(nodes: &[DecTrieNode]) -> Result<(), String> {
    for (ni, node) in nodes.iter().enumerate() {
        for (i, (m1, v1, _)) in node.edges.iter().enumerate() {
            for (j, (m2, v2, _)) in node.edges.iter().enumerate().skip(i + 1) {
                // 存在字节 b 使 (b&m1)==v1 且 (b&m2)==v2 当且仅当两值在共同掩码位一致。
                let overlaps = (*m1 != 0xFF || *m2 != 0xFF) && ((*v1 & *m2) == (*v2 & *m1));
                if overlaps {
                    return Err(format!(
                        "ISA-DSL decode trie: node {ni} edges [{i}]({m1:02x}/{v1:02x}) and [{j}]({m2:02x}/{v2:02x}) overlap — ambiguous byte dispatch; make the encodings disjoint"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// 每层按一个输入字节分派；同层掩码已经过互斥检查。分支数只增加 match 臂数，
/// 不增加生成语法树的深度，避免宽节点让宿主解析器消耗与兄弟数成正比的调用栈。
fn emit_dec_trie(nodes: &[DecTrieNode], idx: usize, off: usize) -> TokenStream {
    let node = &nodes[idx];
    let mut body = TokenStream::new();
    // 固定字节更具体，先试子节点。否则通用内存 lea 会吞掉固定 disp32 形态，
    // 再编码时将零位移压短，破坏链接字段。子节点失败仍能回退，不屏蔽合法通用指令。
    if !node.edges.is_empty() {
        let depth = off + 1;
        let branches = node.edges.iter().map(|(mask, value, child)| {
            let sub = emit_dec_trie(nodes, *child, depth);
            quote! { byte if (byte & #mask) == #value => { #sub } }
        });
        body.extend(quote! {
            if __o + #depth <= bytes.len() {
                match bytes[__o + #off] {
                    #(#branches,)*
                    _ => {}
                }
            }
        });
    }
    for arm in &node.arms {
        body.extend(arm.clone());
    }
    body
}

/// 变长 decode：共享前缀扫描 + 字节前缀决策树（替代线性声明序 if 链）。
struct PrefixMatch {
    key: Vec<(u8, u8)>,
    guard: TokenStream,
    literal_len: usize,
}

impl PrefixMatch {
    fn new(model: &IsaModel, info: &InstInfo, ctx: &VlenCtx) -> Result<Self, String> {
        let mut key = Vec::new();
        let mut guards = Vec::new();
        if let Some(prefix) = &info.form.prefix {
            for part in prefix.parts() {
                if part == "opsize" {
                    continue;
                }
                let value = if part == "field" {
                    info.inst
                        .fields
                        .as_ref()
                        .and_then(|f| f.get("prefix"))
                        .copied()
                        .unwrap_or(0)
                } else {
                    parse_u64(part).ok_or_else(|| format!("invalid prefix {part:?}"))?
                };
                if value == 0 {
                    // 无前缀是“没有选择标记”，地址覆盖及 REX 不影响该选择。
                    let selectors = model
                        .conventions
                        .prefix_scan
                        .iter()
                        .flatten()
                        .filter(|e| e.selects_instruction())
                        .map(|e| e.bounds())
                        .collect::<Result<Vec<_>, _>>()?;
                    for (lo, hi) in selectors {
                        guards.push(quote! { !(#lo..=#hi).any(|b| __prefix_seen[usize::from(b)]) });
                    }
                } else {
                    let byte =
                        u8::try_from(value).map_err(|_| "prefix exceeds one byte".to_string())?;
                    match model.prefix_for_byte(byte)? {
                        Some(entry) if entry.width() == 1 => {
                            guards.push(quote! { __prefix_seen[usize::from(#byte)] })
                        }
                        Some(_) => {
                            return Err(format!(
                                "[inst.{}]: multi-byte prefix requires its encoding effect",
                                info.inst.name
                            ));
                        }
                        None => {
                            let offset = key.len();
                            key.push((0xFF, byte));
                            guards.push(quote! { bytes.get(__o + #offset) == Some(&#byte) });
                        }
                    }
                }
            }
        }
        if let Some(width) = ctx.decode_width_guard {
            guards.push(quote! { __opsize == #width });
        }
        if ctx.decode_width_neq64 {
            guards.push(quote! { __opsize != 8 });
        }
        let literal_len = key.len();
        key.extend(vlen_decode_key(info, ctx));
        Ok(Self {
            key,
            guard: quote! { true #(&& #guards)* },
            literal_len,
        })
    }

    /// 未被扫描表消费的字节保留在分派树里，候选体使用推进后的局部游标。
    fn wrap(&self, body: TokenStream) -> TokenStream {
        let guard = &self.guard;
        let len = self.literal_len;
        quote! { if #guard { let __o = __o + #len; #body } }
    }
}

/// `pub(crate)`：由 `codegen::generate()` 按 `variable_length` 分派调用。
pub(crate) fn gen_vlen_decode(infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
    let endian = model.meta.endian;
    let mut groups: Vec<(Vec<(u8, u8)>, TokenStream)> = Vec::new();
    // 相同字节键下，显式前缀的候选先于通用形态；否则普通 call 会吞掉
    // TLS 松弛协议的前缀，导致 decode→encode 丢字节。相同优先级仍保持声明序。
    let mut ordered: Vec<_> = infos.iter().collect();
    ordered.sort_by_key(|info| {
        std::cmp::Reverse(info.form.prefix.as_ref().map_or(0, |prefix| {
            prefix
                .parts()
                .iter()
                .filter(|part| {
                    if part.as_str() == "field" {
                        info.inst
                            .fields
                            .as_ref()
                            .and_then(|f| f.get("prefix"))
                            .is_some_and(|&v| v != 0)
                    } else {
                        parse_u64(part).is_some_and(|v| v != 0)
                    }
                })
                .count()
        }))
    });
    for info in ordered {
        let vn = &info.vn;
        let ctx = vlen_ctx(info, model)?;
        let prefix = PrefixMatch::new(model, info, &ctx)?;
        let key = prefix.key.clone();
        // EVEX 指令走独立 arm（62 + P0/P1/P2 guard）
        if ctx.evex.is_some() {
            groups.push((
                key,
                prefix.wrap(gen_vlen_evex_decode_arm(model, info, &ctx, endian)?),
            ));
            continue;
        }
        // VEX 指令走独立 arm（C4 + vex2/vex3 guard）
        if ctx.vex.is_some() {
            groups.push((
                key,
                prefix.wrap(gen_vlen_vex_decode_arm(model, info, &ctx, endian)?),
            ));
            continue;
        }
        // `+r` 形式：opcode 含 reg 低 3 位（50/58/B8/C8...）
        if let Some(base) = ctx.opcode_reg {
            groups.push((
                key,
                prefix.wrap(gen_vlen_opcode_reg_decode_arm(info, &ctx, base, endian)?),
            ));
            continue;
        }
        let form = &info.form;
        let mut conds: Vec<TokenStream> = Vec::new();
        // 前缀与宽度守卫由 PrefixMatch 统一包装，所有编码形态使用同一规则。
        let mut off = 0usize;
        if let Some(esc) = &form.escape {
            for e in esc {
                conds.push(quote! { bytes[__o + #off] == #e as u8 });
                off += 1;
            }
        }
        let opcode = info.inst.opcode.unwrap();
        if info
            .operands
            .iter()
            .any(|(_, _, s, _)| s.kind == OperandKind::Cond)
        {
            // 条件码在 opcode 低 4 位：guard 匹配高 4 位（JCC/SETCC/CMOVCC）
            conds.push(quote! { (bytes[__o + #off] & 0xF0) == (#opcode & 0xF0) as u8 });
            // v21 W6+：字段是 IR 条件枚举 ⇒ **这一位的码必须有 IR 对应**，否则这个
            // 候选不成立（放进守卫里判——写成 `return None` 会中断整条解码）。
            let bank = info
                .operands
                .iter()
                .find(|(_, _, s, _)| s.kind == OperandKind::Cond)
                .map(|(_, _, s, _)| s.cond_bank)
                .unwrap_or(crate::dsl::model::CondBank::Int);
            let fold = match bank {
                crate::dsl::model::CondBank::Int => quote! { intcc_of },
                crate::dsl::model::CondBank::Float => quote! { floatcc_of },
                crate::dsl::model::CondBank::Flag => quote! { flagcc_of },
            };
            conds.push(quote! { #fold(bytes[__o + #off] & 0x0F).is_some() });
        } else {
            conds.push(quote! { bytes[__o + #off] == #opcode as u8 });
        }
        off += 1;
        // 固定 ModRM 字节（MFENCE 0F AE F0 等无操作数指令）占 1 字节并精确匹配。
        if let Some(fm) = ctx.modrm_fixed {
            conds.push(quote! { bytes[__o + #off] == #fm as u8 });
            off += 1;
        }
        // 无 ModRM 形式（JMP/CALL rel32、RET、MFENCE 固定字节）：imm/label
        // 紧接 opcode；有 ModRM 形式：modrm 在 opcode 之后。
        let no_modrm = ctx.modrm.is_none();
        let modrm_idx = off; // modrm 在 bytes[__o + modrm_idx]（无 modrm 时无用）
        if !no_modrm {
            off += 1;
        }
        let total = off + ctx.imm_bytes;
        let imm_bytes = ctx.imm_bytes;
        let len = total;
        let cond = if conds.is_empty() {
            quote! { true }
        } else {
            quote! { #(#conds)&&* }
        };
        // 字段提取表达式：modrm 语义决定 reg/rm/base/mem 的来源
        let imm_start = total - ctx.imm_bytes;
        let field_expr = |i: usize, slot: &OperandSlot| -> Result<TokenStream, String> {
            let reg_field = quote! { ((__modrm >> 3) & 7) as u32 | __rex_r };
            let rm_field = quote! { ((__modrm & 7) as u32) | __rex_b };
            // Reg 构造按宽度视图（固定宽度组 / 多态 __opsize）。
            // modrm 只在 Reg/Mem 操作数上有意义——无 ModRM 形式（REL32/NOOP）
            // 仍会走本闭包处理 imm/label/cond，故不能在这里无条件 unwrap。
            let need_modrm = || {
                ctx.modrm.ok_or_else(|| {
                    format!("[inst.{}]: reg/mem 操作数需要 modrm 映射", info.inst.name)
                })
            };
            match slot.kind {
                OperandKind::Bits => Err(format!(
                    "[inst.{}]: kind = \"bits\" 暂不支持变长（prefix_scan）ISA",
                    info.inst.name
                )),
                OperandKind::Reg => {
                    if ctx.modrm.is_none() {
                        let entries = register_encoding::entries(model, slot)?;
                        let [(_, _, code)] = entries.as_slice() else {
                            return Err(format!(
                                "[inst.{}]: 无 ModRM 的寄存器槽 {} 必须声明单一固定身份",
                                info.inst.name, slot.name
                            ));
                        };
                        let view = ctx.reg_view.get(i).copied().flatten();
                        return Ok(field_ctor_expr_view(slot, quote! { #code }, view));
                    }
                    let mm = need_modrm()?;
                    let view = ctx.reg_view.get(i).copied().flatten();
                    let fe = |v: TokenStream| field_ctor_expr_view(slot, v, view);
                    // 与编码侧同一套索引推导（v14 的 6 张位置表收敛成 3 条规则）
                    if Some(i) == mm.reg {
                        Ok(fe(reg_field))
                    } else if Some(i) == mm.rm {
                        // 内存形式的 rm 是基址寄存器；寄存器形式直接取 rm 字段。
                        // `[base]` 简写里的这个槽**就是地址** ⇒ 按**地址类**建
                        //（`__acl`：带地址尺寸覆盖前缀时是覆盖宽度）——不能按数据槽的
                        // 宽度视图建，否则 `[RCX]` 编码、`[ECX]` 解码的宽度不对称，
                        // `0x67` 会凭空多出/丢掉（v20 V10 的宽度视图只对数据有意义）。
                        if mm.mem {
                            let decoded = register_encoding::decode_class(
                                slot,
                                quote! { __base },
                                quote! { __acl },
                            );
                            Ok(quote! { (#decoded)? })
                        } else {
                            Ok(fe(rm_field))
                        }
                    } else {
                        Ok(fe(quote! { __vvvv as u32 }))
                    }
                }
                OperandKind::Mem => {
                    let mm = need_modrm()?;
                    if Some(i) == mm.rm && mm.memref {
                        // `base` 是 Option：`__base_absent`（mod=00 + SIB.base=101）
                        // 就是 x86 的**无基址**绝对地址形态（v20 V10）。
                        Ok(memory_value(slot))
                    } else {
                        Err(format!(
                            "[inst.{}]: mem 操作数 {i} 不是 modrm.rm 指向的内存操作数",
                            info.inst.name
                        ))
                    }
                }
                OperandKind::Cond => {
                    // 条件码 = opcode 字节低 4 位（JCC/SETCC/CMOVCC）；
                    // opcode 在 modrm_idx - 1（modrm_idx = opcode 后位置）
                    let cond_off = modrm_idx.saturating_sub(1);
                    // v21 W6+：按槽的银行折成 IR 条件；没有 `ir` 对应的码表达不了
                    // （候选守卫已判掉 ⇒ 这里不可达）。
                    let (fold, ty) = match slot.cond_bank {
                        crate::dsl::model::CondBank::Int => {
                            (quote! { intcc_of }, quote! { forge_ir::IntCC })
                        }
                        crate::dsl::model::CondBank::Float => {
                            (quote! { floatcc_of }, quote! { forge_ir::FloatCC })
                        }
                        crate::dsl::model::CondBank::Flag => {
                            (quote! { flagcc_of }, quote! { FlagCC })
                        }
                    };
                    Ok(quote! {
                        match #fold(bytes[__o + #cond_off] & 0x0F) {
                            Some(c) => c,
                            None => unreachable!(
                                "候选守卫已判掉没有 IR 对应的条件码（槽类型 = {}）",
                                stringify!(#ty)
                            ),
                        }
                    })
                }
                OperandKind::Imm | OperandKind::Label => {
                    let raw = if ctx.modrm.is_some_and(|m| m.mem) {
                        memory_immediate(ctx.imm_bytes, endian)
                    } else {
                        imm_read_ts(imm_start, ctx.imm_bytes, endian)
                    };
                    let signed = slot.signed.unwrap_or(false);
                    let w = slot.width.unwrap_or(32);
                    if signed {
                        Ok(sign_extend_ts(raw, w))
                    } else {
                        Ok(quote! { #raw as i64 })
                    }
                }
            }
        };
        let mut binds: Vec<TokenStream> = Vec::new();
        let mut ctor_fields: Vec<TokenStream> = Vec::new();
        for (i, (_, fid, slot, _)) in info.operands.iter().enumerate() {
            let expr = field_expr(i, slot)?;
            binds.push(quote! { let #fid = #expr; });
            ctor_fields.push(quote! { #fid });
        }
        let ctor = if info.operands.is_empty() {
            quote! { Inst::#vn }
        } else {
            quote! { Inst::#vn { #(#ctor_fields),* } }
        };
        // ext 形式：ModRM.reg 必须等于固定扩展码
        let modrm_guard: TokenStream = if no_modrm {
            quote! {}
        } else if ctx.modrm.unwrap().reg.is_none() {
            // 固定扩展码形式（`reg = <整数>`）：ModRM.reg 必须等于该码
            let ext = ctx.modrm.unwrap().ext;
            quote! { && ((__modrm >> 3) & 7) as u64 == #ext }
        } else {
            quote! {}
        };
        if no_modrm {
            // 无 ModRM：opcode（+imm）直接匹配，无 reg/rm 提取。
            groups.push((
                key,
                prefix.wrap(quote! {
                    if __o + #total <= bytes.len() && #cond {
                        if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                            return Some((inst, __o + #len - __virt));
                        }
                    }
                }),
            ));
        } else if ctx.modrm.unwrap().is_mem() {
            // 内存形式：mod≠3 + SIB（index=4 无 index）+ disp8/disp32 + RIP-rel 拒绝。
            // MemReg（无 disp 语义）只接受 mod∈{0,1} 且 mod=1 时 disp==0
            //（force_disp_base 的 disp8=0）；MemRefOp 接受 mod∈{0,1,2}。
            let m = ctx.modrm.unwrap();
            let mod_guard: TokenStream = if m.mem && !m.memref {
                quote! { __mod != 3 && __mod != 2 }
            } else {
                quote! { __mod != 3 }
            };
            // SIB/位移解码是三条路径（普通/VEX/EVEX）共用的一份；`memref=false`
            // （`rm = "[reg]"` 的基址简写）由它拒绝索引、且只认 disp8=0。
            let mem_decode = gen_mem_decode(
                model,
                &quote! { __rex_b },
                &quote! { __rex_x },
                m.memref,
                None,
            );
            groups.push((
                key,
                prefix.wrap(quote! {
                    if __o + #total <= bytes.len() && #cond {
                        let __modrm = bytes[__o + #modrm_idx];
                        let __mod = __modrm >> 6;
                        // `#modrm_guard` = 固定扩展码（`F7 /2` 的 2）也**必须**在内存分支
                        // 上判：同一 opcode 的一元族（not/neg/mul/imul/div/idiv）只差
                        // ModRM.reg 那 3 位，漏判就会全部解成**声明在前**的那一条
                        // （实测 `neg dword ptr [rax]` 解成 `NotMem32`）。
                        if #mod_guard #modrm_guard && !(__mod == 0 && (__modrm & 7) == 5) {
                            let mut __o2 = __o + #modrm_idx + 1;
                            #mem_decode
                            if __sib_ok && __disp_ok {
                                if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                                    return Some((inst, __o2 + #imm_bytes - __virt));
                                }
                            }
                        }
                    }
                }),
            ));
        } else {
            let address_guard = match ctx.modrm.unwrap().fixed_address {
                Some((mode, rm)) => quote! { (__modrm & 0xc7) as u64 == ((#mode << 6) | #rm) },
                None => quote! { (__modrm >> 6) == 3 },
            };
            groups.push((
                key,
                prefix.wrap(quote! {
                    if __o + #total <= bytes.len() && #cond {
                        let __modrm = bytes[__o + #modrm_idx];
                        if #address_guard #modrm_guard {
                            if let Some(inst) = (|| -> Option<Inst> { #(#binds)* Some(#ctor) })() {
                                return Some((inst, __o + #len - __virt));
                            }
                        }
                    }
                }),
            ));
        }
    }
    let nodes = build_dec_trie(&groups);
    check_dec_trie_overlaps(&nodes)?;
    let dispatch = emit_dec_trie(&nodes, 0, 0);
    let scan_loop = gen_prefix_scan_loop(model)?;
    let normalize = gen_rex2_normalize(model)?;
    // E-②：default_opsize（[encoding].default_opsize，位）作为 decode 的 __opsize
    // 初始值（无前缀时的缺省宽度；缺省 4 = 32 位——现状语义）。
    let default_opsize: u16 = model
        .encoding
        .default_opsize
        .map(|b| (b / 8) as u16)
        .unwrap_or(4);
    Ok(quote! {
        /// 解码字节流开头的单条指令；共享前缀扫描（`[conventions.prefix_scan]`
        /// 声明驱动）+ 字节前缀决策树，无匹配 → None。返回 (指令, 消费字节数)。
        #[allow(clippy::int_plus_one)]
        pub fn decode(bytes: &[u8]) -> Option<(Inst, usize)> {
            // APX REX2 归一化（`__virt` = 补了几个虚拟字节，返回长度时减回）。
            let mut __virt: usize = 0;
            let mut __owned: Vec<u8> = Vec::new();
            #normalize
            let mut __o = 0usize;
            let mut __opsize: u16 = #default_opsize;

            let mut __prefix_seen = [false; 256];
            let mut __p_asz = false;



            let mut __rex_r: u32 = 0;
            let mut __rex_x: u32 = 0;
            let mut __rex_b: u32 = 0;
            let mut __rex2 = false;
            let mut __m0 = false;
            #scan_loop
            let _ = (__rex2, __m0, __virt);
            #dispatch
            None
        }

        /// 解码并报告部分匹配偏移：变长 ISA 失败 → Err(已消费前缀字节数)。
        /// 实现：先调 `decode(bytes)`（完整路径，含前缀扫描）；成功返回
        /// 完整结果。失败时单独扫描前缀得到 `__o`（已消费的前缀字节数）
        /// 作为 Err 偏移——指令字节不匹配但前缀已被消费。
        pub fn decode_partial(bytes: &[u8]) -> Result<(Inst, usize), usize> {
            if let Some(r) = decode(bytes) {
                return Ok(r);
            }
            // 失败：扫描前缀（与 decode 内部一致），报告部分匹配偏移。
            // 这里**不做归一化**：报的是原字节流里被消费的前缀字节数
            // （REX2 算 2——`0xD5` + payload，虚拟的那个 `0F` 不属于输入）。
            let mut __o = 0usize;
            let mut __opsize: u16 = #default_opsize;

            let mut __prefix_seen = [false; 256];
            let mut __p_asz = false;



            let mut __rex_r: u32 = 0;
            let mut __rex_x: u32 = 0;
            let mut __rex_b: u32 = 0;
            let mut __rex2 = false;
            let mut __m0 = false;
            #scan_loop
            let _ = (
                __opsize, __prefix_seen, __p_asz, __rex_r, __rex_x, __rex_b,
                __rex2, __m0,
            );
            Err(__o)
        }
    })
}

/// 前缀扫描条目的字节匹配条件（`__b` = 当前字节）——扫描循环与 REX2 归一化前置步
/// 共用一份（`0xD5` 也必须被"这就是个前缀"的判定覆盖，两侧不能各判一套）。
fn scan_guard_ts(i: usize, e: &PrefixScanEntry) -> Result<TokenStream, String> {
    let (lo, hi) = e
        .bounds()
        .map_err(|e| format!("[conventions.prefix_scan][{i}]: {e}"))?;
    Ok(quote! { (#lo..=#hi).contains(&__b) })
}

/// 生成变长解码的前缀扫描循环：每条目一个 `else if`，效果集驱动
/// `__opsize`/前缀标志/REX 位/地址尺寸覆盖标志。非 x86 ISA 声明空表 → 立即 break。
fn gen_prefix_scan_loop(model: &IsaModel) -> Result<TokenStream, String> {
    let entries: Vec<PrefixScanEntry> = model.prefix_scan_entries();
    let mut stmts: Vec<TokenStream> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let mut eff: Vec<TokenStream> = Vec::new();
        for fx in &e.effects {
            eff.push(match *fx {
                PrefixEffect::Opsize(bits) => {
                    let bytes = bits / 8;
                    quote! { __opsize = #bytes; }
                }
                PrefixEffect::Marker => quote! {},
                // 地址尺寸覆盖（x86 的 67）：地址寄存器改按覆盖宽度解（见
                // `gen_mem_decode` 的 `__acl`）。位宽本身由模型侧选覆盖地址类
                // （`__ADDR_CLASS_OVR`），这里只要"见过这个前缀"这一个事实。
                PrefixEffect::AddrSize(_) => quote! { __p_asz = true; },
                PrefixEffect::Rex => quote! {
                    __rex_r = (((__b >> 2) & 1) as u32) << 3;
                    __rex_x = (((__b >> 1) & 1) as u32) << 3;
                    __rex_b = ((__b & 1) as u32) << 3;
                    if (__b & 0x08) != 0 { __opsize = 8; }
                },
                // APX 的 REX2（`0xD5` + payload）：**吃两个字节**。payload =
                // `M0 R4 X4 B4 W R3 X3 B3`——低 4 位就是 REX 的 W/R3/X3/B3，高半的
                // R4/X4/B4 是 5 位寄存器字段的第 4 位（与低 3 位一起存进同一变量，
                // 使用处直接 `| __rex_r`）。
                PrefixEffect::Rex2 => quote! {
                    let __b2 = bytes[__o + 1];
                    __rex2 = true;
                    __m0 = (__b2 & 0x80) != 0;
                    __rex_r = ((((__b2 >> 2) & 1) as u32) << 3)
                        | ((((__b2 >> 6) & 1) as u32) << 4);
                    __rex_x = ((((__b2 >> 1) & 1) as u32) << 3)
                        | ((((__b2 >> 5) & 1) as u32) << 4);
                    __rex_b = (((__b2 & 1) as u32) << 3)
                        | ((((__b2 >> 4) & 1) as u32) << 4);
                    if (__b2 & 0x08) != 0 { __opsize = 8; }
                },
            });
        }
        // 效果可能**多吃一个字节**（`rex2` 是 `0xD5` + payload 两字节）。
        let width = e.width();
        let guard = scan_guard_ts(i, e)?;
        let kw = if i == 0 {
            quote! { if }
        } else {
            quote! { else if }
        };
        stmts.push(quote! { #kw #guard {
            // 不完整前缀不能消费超出输入的字节，也不能把缺失 payload 当零。
            if bytes.len() - __o < #width { break; }
            __prefix_seen[usize::from(__b)] = true;
            #(#eff)* __o += #width;
        } });
    }
    // **空前缀表**（非 x86 的 `prefix_scan` ISA，例如 W11 的变长夹具）：没有条目可扫 ⇒
    // 循环体只可能是"立刻停"。早先这里无条件发 `else { break; }`，表空时 `#(#stmts)*`
    // 为空 ⇒ 只剩一个**孤儿 `else`** ⇒ 生成物不是合法 Rust（实测
    // `gen_file.rs` 报 `expected an expression, found keyword \`else\``）。x86 有表、
    // 走的还是下面那条原路径 ⇒ 生成物逐字节不变。
    if stmts.is_empty() {
        return Ok(quote! {
            while __o < bytes.len() {
                let __b = bytes[__o];
                break;
            }
        });
    }
    Ok(quote! {
        while __o < bytes.len() {
            let __b = bytes[__o];
            #(#stmts)*
            else { break; }
        }
    })
}

/// REX2（APX）归一化的**前置步**：把被 `M0` 取代的 `0F` 字节补回字节流。
///
/// 为什么要补：译码派发树按"escape + opcode + ModRM"的**静态偏移**匹配（这正是它能
/// 用 trie 的原因）。REX2 的 `M0=1` 表示映射是 `0F`、却没有那个字节——补齐之后 REX2
/// 的字节流与 legacy `0F` **完全同形**，整棵派发树一行都不用改，只是 arm 返回的消费
/// 长度要减掉补进去的字节数（`__virt`）。
///
/// 谱没声明 `rex2` 前缀效果（非 x86）⇒ 返回空 TokenStream（生成物里一行不发）。
fn gen_rex2_normalize(model: &IsaModel) -> Result<TokenStream, String> {
    let entries: Vec<PrefixScanEntry> = model.prefix_scan_entries();
    let Some(rex2_byte) = model.prefix_byte(PrefixEffect::Rex2)? else {
        return Ok(quote! {});
    };
    let mut guards: Vec<(TokenStream, usize)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        // REX2 条目**不进这个前置扫**：它是"要找的东西"，扫到它就停下（`else break`），
        // 由下面的检查按 `D5` + payload 处理。把它当普通前缀跳过去会读不到 payload。
        if e.effects.contains(&PrefixEffect::Rex2) {
            continue;
        }
        // 其余前缀按自己的**宽度**前进（普通前缀都是 1 字节；宽度由效果声明）。
        let width = e.width();
        guards.push((scan_guard_ts(i, e)?, width));
    }
    let mut arms: Vec<TokenStream> = Vec::new();
    for (i, (g, w)) in guards.iter().enumerate() {
        let kw = if i == 0 {
            quote! { if }
        } else {
            quote! { else if }
        };
        arms.push(quote! { #kw #g { __v += #w; } });
    }
    let scan = if arms.is_empty() {
        quote! {}
    } else {
        quote! { while let Some(&__b) = bytes.get(__v) { #(#arms)* else { break; } } }
    };
    Ok(quote! {
        // 扫过 REX2 **之外**的前缀，停在第一条"不是前缀"的字节上（REX2 就在那里）。
        let mut __v = 0usize;
        #scan
        // REX2 且 M0=1（payload bit7）：映射是 0F，补一个虚拟的 0F 字节。
        if bytes.get(__v) == Some(&#rex2_byte)
            && bytes.get(__v + 1).is_some_and(|p| p & 0x80 != 0)
        {
            __owned.reserve(bytes.len() + 1);
            __owned.extend_from_slice(&bytes[..__v + 2]);
            __owned.push(0x0Fu8);
            __owned.extend_from_slice(&bytes[__v + 2..]);
            __virt = 1;
        }
        let bytes: &[u8] = if __virt == 0 { bytes } else { &__owned };
    })
}

/// 内存寻址的强制位移基址（conventions.modrm.force_disp_base，缺省空）。
fn mem_force_disp(model: &IsaModel, info: &InstInfo) -> Result<Vec<u8>, String> {
    if let Some(modrm) = &model.conventions.modrm {
        return Ok(modrm.force_disp_base.clone());
    }
    let _ = info;
    Ok(Vec::new())
}

/// 内存形式的 ModRM + SIB + 位移发射（**未压缩位移**：普通 ModRM 与 VEX 两条路径共用；
/// EVEX 的 disp8 要按 `disp_scale` 压缩，自带一份）。
///
/// 前置局部：`__reg`（reg 字段值）、`__rm`（rm/SIB.base 值）、`__idx`（SIB index，4 =
/// 无）、`__sc`（SIB 的 scale 位）、`__bytes`（输出缓冲）。
///
/// `__abs = true` = **无基址**（`MemRef.base` 为 None，模板里没写 `{base}`）：x86 唯一
/// 能表示"没有基址"的编码是 `mod=00` + `rm=100` + `SIB.base=101` + **disp32**，
/// 所以此时固定 mod=00、强制发射 SIB、并**总是**写 4 字节位移（disp32 不是可省的
/// 位移，它就是地址本身）。`__rm` 在无基址时被取成 5（SIB 的"无基址"值）。
fn gen_mem_modrm(disp: &TokenStream, force_toks: &[TokenStream], abs: &TokenStream) -> TokenStream {
    quote! {
        let __disp = #disp;
        let __abs = #abs;
        const FORCE_DISP: &[u8] = &[#(#force_toks),*];
        let __force = FORCE_DISP.contains(&(__rm as u8));
        let __mod: u8 = if __abs {
            0
        } else if __disp == 0 && !__force {
            0
        } else if (-128i64..=127i64).contains(&__disp) {
            1
        } else {
            2
        };
        let __sib = __abs || (__rm & 7) == 4 || __idx != 4;
        if __sib {
            __bytes.push((((__mod as u64) << 6) | ((__reg & 7) << 3) | 4) as u8);
            __bytes.push((((__sc as u64) << 6)
                | (((__idx & 7) as u64) << 3) | (__rm & 7)) as u8);
        } else {
            __bytes.push((((__mod as u64) << 6) | ((__reg & 7) << 3) | (__rm & 7)) as u8);
        }
        if __mod == 1 {
            __bytes.push(__disp as u8);
        } else if __mod == 2 || __abs {
            __bytes.extend_from_slice(&(__disp as u32).to_le_bytes());
        }
    }
}

/// 内存形式的 ModRM **解码**（rm/SIB + 位移），三条解码路径（普通 / VEX / EVEX）共用。
///
/// 前置局部由调用方提供：`__modrm`（ModRM 字节）、`__mod`、`__o2`（消费游标，
/// 已指向 ModRM 之后）、`bytes`。本宏发射后面要用到的全部局部：
/// `__base` / `__base_absent` / `__index_reg` / `__scale` / `__sib_ok` /
/// `__disp` / `__disp_ok`。
///
/// - `b_bit` / `x_bit`：该路径的 B / X 扩展位表达式（普通 = `__rex_b`，VEX/EVEX = 解反后的 `__b`/`__x`）；
/// - `memref`：`rm` 引用的是 `mem` 槽（true，带 disp/index/scale）还是 `reg` 槽的
///   `[base]` 简写（false）——简写不接受索引、也不接受 mod=2/disp32；
/// - `disp8_scale`：EVEX 的 disp8 是**压缩位移**，给 `Some(scale 表达式)` 就按它回乘。
///
/// `__base_absent`（v20 V10）= `mod=00` + `SIB.base=101` 且 B=0：x86 的**无基址**
/// 绝对地址形态（disp32 跟随）——与编码侧的 `gen_mem_modrm` 对称。
///
/// 本 ISA 声明了**地址尺寸覆盖前缀**（`[conventions.prefix_scan]` 的 `addr32`/`addr16`
/// 效果，x86 = `0x67`）时，额外发射 `__acl`（本条的地址类）：解码时看到该前缀
/// （`__p_asz`）就按覆盖宽度建 base/index——`[eax]` 与 `[rax]` 是**不同地址**，
/// 不能都建成 64 位。调用方随后用 `__acl` 建 `MemRef::base`。
fn gen_mem_decode(
    model: &IsaModel,
    b_bit: &TokenStream,
    x_bit: &TokenStream,
    memref: bool,
    disp8_scale: Option<&TokenStream>,
) -> TokenStream {
    let disp8 = match disp8_scale {
        Some(sc) => quote! { ((bytes[__o2] as i8) as i64) * (#sc as i64) },
        None => quote! { (bytes[__o2] as i8) as i64 },
    };
    let base_absent_detect = if memref {
        quote! {
            // `mod=00` + `SIB.base=101`（且 B=0）= **无基址**（后跟 disp32）：
            // 这是 x86 表示绝对地址的形态，因此 `MemRef.base` 可以为 `None`。
            if __mod == 0 && (__sib_byte & 7) == 5 && #b_bit == 0 {
                __base_absent = true;
            }
        }
    } else {
        // `[base]` 简写**表示不了"没有基址"**：不拒就会把 `mod=00` + `SIB.base=101`
        // 当成 `[RBP]` 解出来，还少读 4 字节 disp32，把真正的 MemRef 形式
        //（`base = None`）挤掉。
        quote! {
            if __mod == 0 && (__sib_byte & 7) == 5 {
                __sib_ok = false;
            }
        }
    };
    let after_sib = if memref {
        quote! {}
    } else {
        quote! {
            // `[base]` 简写不接受 SIB 索引（否则会吞掉 MemRef 形式的索引寻址字节）。
            if __index_code.is_some() {
                __sib_ok = false;
            }
        }
    };
    let disp_read = if memref {
        quote! {
            if __mod == 1 {
                if __o2 < bytes.len() {
                    __disp = #disp8;
                    __o2 += 1;
                } else {
                    __disp_ok = false;
                }
            } else if __mod == 2 || __base_absent {
                // disp32：mod=10 的普通位移，或"无基址"形态的**地址本身**。
                if __o2 + 3 < bytes.len() {
                    __disp = i32::from_le_bytes([
                        bytes[__o2],
                        bytes[__o2 + 1],
                        bytes[__o2 + 2],
                        bytes[__o2 + 3],
                    ]) as i64;
                    __o2 += 4;
                } else {
                    __disp_ok = false;
                }
            }
        }
    } else {
        // `[base]` 简写只有 disp8=0 一种位移（mod=1）——非 0 即不是这个形态。
        quote! {
            if __mod == 1 {
                if __o2 < bytes.len() {
                    __disp = (bytes[__o2] as i8) as i64;
                    __o2 += 1;
                    if __disp != 0 {
                        __disp_ok = false;
                    }
                } else {
                    __disp_ok = false;
                }
            }
        }
    };
    let addr_ovr = model.addr_size_override().ok().flatten().is_some();
    let acl = if addr_ovr {
        quote! {
            // 地址类：有地址尺寸覆盖前缀（x86 的 67）⇒ 按覆盖宽度建 base/index。
            let __acl: forge_ir::RegClass =
                if __p_asz { __ADDR_CLASS_OVR } else { __ADDR_CLASS };
        }
    } else {
        quote! { let __acl: forge_ir::RegClass = __ADDR_CLASS; }
    };
    quote! {
        #acl
        let mut __base: u32 = ((__modrm & 7) as u32) | #b_bit;
        let mut __base_absent = false;
        let mut __index_code: Option<u32> = None;
        let mut __scale: u8 = 1;
        let mut __sib_ok = true;
        if (__modrm & 7) == 4 {
            if __o2 < bytes.len() {
                let __sib_byte = bytes[__o2];
                __o2 += 1;
                let __idx4: u32 = ((__sib_byte >> 3) & 7) as u32;
                let __idx_full: u32 = __idx4 | #x_bit;
                let __sc_bits = (__sib_byte >> 6) & 3;
                __scale = match __sc_bits { 1 => 2, 2 => 4, 3 => 8, _ => 1 };
                __base = ((__sib_byte & 7) as u32) | #b_bit;
                #base_absent_detect
                if __idx_full == 4 {
                    __index_code = None;
                } else {
                    __index_code = Some(__idx_full);
                }
            } else {
                __sib_ok = false;
            }
        }
        #after_sib
        let mut __disp: i64 = 0;
        let mut __disp_ok = true;
        #disp_read
    }
}

/// 读取尾部立即数（从 `__o + start` 起读 `bytes` 字节 → u64 原始值）。
/// 端序由 `[meta].endian` 决定（little = 现状；big → 大端装配）。
fn memory_immediate(width: usize, endian: Endian) -> TokenStream {
    let raw = imm_read_ts(0, width, endian);
    quote! { {
        // SIB／位移长度是动态的；尾部不足只拒绝当前候选，不能越界读取。
        let bytes = bytes.get(__o2..__o2.checked_add(#width)?)?;
        let __o = 0usize;
        #raw
    } }
}

fn imm_read_ts(start: usize, bytes: usize, endian: Endian) -> TokenStream {
    let le = endian == Endian::Little;
    match bytes {
        1 => quote! { bytes[__o + #start] as u64 },
        2 => {
            let (a, b) = (
                quote! { bytes[__o + #start] },
                quote! { bytes[__o + #start + 1] },
            );
            if le {
                quote! { u16::from_le_bytes([#a, #b]) as u64 }
            } else {
                quote! { u16::from_be_bytes([#a, #b]) as u64 }
            }
        }
        4 => {
            let (a, b, c, d) = (
                quote! { bytes[__o + #start] },
                quote! { bytes[__o + #start + 1] },
                quote! { bytes[__o + #start + 2] },
                quote! { bytes[__o + #start + 3] },
            );
            if le {
                quote! { u32::from_le_bytes([#a, #b, #c, #d]) as u64 }
            } else {
                quote! { u32::from_be_bytes([#a, #b, #c, #d]) as u64 }
            }
        }
        8 => {
            let (a, b, c, d, e, f, g, h) = (
                quote! { bytes[__o + #start] },
                quote! { bytes[__o + #start + 1] },
                quote! { bytes[__o + #start + 2] },
                quote! { bytes[__o + #start + 3] },
                quote! { bytes[__o + #start + 4] },
                quote! { bytes[__o + #start + 5] },
                quote! { bytes[__o + #start + 6] },
                quote! { bytes[__o + #start + 7] },
            );
            if le {
                quote! { u64::from_le_bytes([#a, #b, #c, #d, #e, #f, #g, #h]) }
            } else {
                quote! { u64::from_be_bytes([#a, #b, #c, #d, #e, #f, #g, #h]) }
            }
        }
        _ => quote! { 0u64 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(edges: Vec<(u8, u8, usize)>) -> DecTrieNode {
        DecTrieNode {
            arms: Vec::new(),
            edges,
        }
    }

    /// 同样长的单字节键，从一条扩到整个字节域：叶子都必须保留，语法嵌套不能随宽度增长。
    #[test]
    fn byte_dispatch_depth_is_independent_of_sibling_count() {
        fn shape(last: u8) -> (usize, usize) {
            let groups: Vec<_> = (0..=last)
                .map(|value| (vec![(u8::MAX, value)], quote! { accept_leaf(#value); }))
                .collect();
            let nodes = build_dec_trie(&groups);
            check_dec_trie_overlaps(&nodes).unwrap();
            let mut pending = vec![(emit_dec_trie(&nodes, 0, 0), 0)];
            let (mut depth, mut leaves) = (0, 0);
            // 迭代读取 token 树，回归本身不依赖宿主栈预算。
            while let Some((stream, level)) = pending.pop() {
                depth = depth.max(level);
                for token in stream {
                    match token {
                        proc_macro2::TokenTree::Group(g) => pending.push((g.stream(), level + 1)),
                        proc_macro2::TokenTree::Ident(i) if i == "accept_leaf" => leaves += 1,
                        _ => {}
                    }
                }
            }
            (depth, leaves)
        }
        let (one, count) = shape(0);
        assert_eq!(count, 1);
        assert_eq!(shape(u8::MAX), (one, 256));
    }

    /// 同一节点的两条边能命中同一字节（精确 0x80 与掩码 0x80..0x8F）→ 拒绝。
    #[test]
    fn trie_overlap_detected() {
        let nodes = vec![
            node(vec![(0xFF, 0x80, 1), (0xF8, 0x80, 2)]),
            node(vec![]),
            node(vec![]),
        ];
        let err = check_dec_trie_overlaps(&nodes).unwrap_err();
        assert!(err.contains("overlap"), "err: {err}");
    }

    /// 不同节点/不相交边 → 通过。
    #[test]
    fn trie_disjoint_ok() {
        // root 边不相交：(0x80 exact) 与 (0x00..0x07 masked)。
        let nodes = vec![
            node(vec![(0xFF, 0x80, 1), (0xF8, 0x00, 2)]),
            node(vec![]),
            node(vec![]),
        ];
        assert!(check_dec_trie_overlaps(&nodes).is_ok());
    }
}
