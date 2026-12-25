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

mod decode;
mod encode;
mod helpers;

pub(crate) use decode::gen_vlen_decode;
pub(crate) use encode::gen_vlen_encode;
