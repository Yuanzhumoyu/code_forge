//! ISA-DSL codegen — TargetMachine 集成层（迭代 5）。
//!
//! 自包含模块（encode/decode/disassemble/assemble）之上生成 forge-codegen
//! 组件：MachineInst impl、TargetEncoder/Decoder/Disassembler/Assembler、
//! TargetABI、TargetFrameLowering、TargetLowering、TargetMachine 组装。
//!
//! 关键语义：
//! - Inst 寄存器字段为类型化 `Reg` 枚举（类型化重构：不再裸 u32）：
//!   符号模板从操作数准入集合选择占位，regalloc 经 inst_ops 分配后传完整 PReg，
//!   set_reg_field 根据物理拓扑转换编码视图；encode 使用槽的编码表。
//! - `uses()/defs()` 返回寄存器字段的物理索引（回填后即分配结果）；regalloc
//!   的活区间由 pipeline 聚合的 `inst_ops` 驱动（见 pipeline/liverange.rs），
//!   MachineInst::uses/defs 仅作辅助查询。
//! - effect 标签（指令 `effect` 键）驱动 is_branch/is_call/is_ret/effects。
//!
//! 机器事实来自谱的 machine、roles、data_width 和操作数结构，调用位置来自
//! 独立 ABI 计划。缺失能力必须报错，不能按已有 ISA 的指令名或字长猜测。
//! 指令 requires 同时服务 VCode 与直接帧发射；生成代码从 CodeSink 读取请求
//! 能力，纯 encode 则保持交叉编码用途。

use crate::dsl::pred::CmpOp;

use super::super::model::*;
use super::super::pred::Pred;
use super::InstInfo;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// 解析 lowering 模板立即数字面量：支持十进制、`0x`/`0X` 十六进制、
/// 负号（含 `-0x…`），超过 i64 正范围的 64 位 hex 按 u64 解析后转
/// 两补码（如 `0x8000000000000000` → i64::MIN）。
pub(crate) fn parse_i64_lit(text: &str) -> Result<i64, ()> {
    let t = text.trim();
    let (neg, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t),
    };
    let v = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).map_err(|_| ()).or_else(|_| {
            // 超出 i64 正范围 → 按 u64 取两补码
            u64::from_str_radix(hex, 16)
                .map(|u| u as i64)
                .map_err(|_| ())
        })?
    } else {
        body.parse::<i64>().map_err(|_| ())?
    };
    Ok(if neg { v.wrapping_neg() } else { v })
}

/// 结构化谓词 → Rust 布尔表达式（属性**按需**取，见 [`attr_expr`]）。
///
/// v18 S8d：谓词引用的属性名在**生成期**就已知，所以直接展开成具体的属性助手调用，
/// 不再经过运行时 `match name { "rd" => … }` 字符串分派。
pub(crate) fn compile_pred_guard(pred: &Pred, model: &IsaModel) -> TokenStream {
    match pred {
        Pred::And(ps) => {
            let gs: Vec<_> = ps.iter().map(|p| compile_pred_guard(p, model)).collect();
            quote! { (#(#gs)&&*) }
        }
        Pred::Or(ps) => {
            let gs: Vec<_> = ps.iter().map(|p| compile_pred_guard(p, model)).collect();
            quote! { (#(#gs)||*) }
        }
        Pred::Not(p) => {
            let g = compile_pred_guard(p, model);
            quote! { !(#g) }
        }
        Pred::Cmp(op, name, want) => {
            let src = attr_expr(name, model);
            let f = match op {
                CmpOp::Eq => quote! { == },
                CmpOp::Ne => quote! { != },
                CmpOp::Lt => quote! { < },
                CmpOp::Le => quote! { <= },
                CmpOp::Gt => quote! { > },
                CmpOp::Ge => quote! { >= },
            };
            quote! { #src.map_or(false, |__g| __g #f #want) }
        }
        Pred::In(name, vals) => {
            let src = attr_expr(name, model);
            quote! { #src.map_or(false, |__g| [#(#vals),*].contains(&__g)) }
        }
        Pred::Range(name, lo, hi) => {
            let src = attr_expr(name, model);
            quote! { #src.map_or(false, |__g| __g >= #lo && __g <= #hi) }
        }
        Pred::IsPow2(name) => {
            let src = attr_expr(name, model);
            quote! { #src.map_or(false, |__g| __g > 0 && (__g & (__g - 1)) == 0) }
        }
        Pred::FitsSigned(name, bits) => {
            let (lo, hi) = crate::dsl::pred::signed_bounds(*bits);
            let src = attr_expr(name, model);
            quote! { #src.map_or(false, |__g| __g >= #lo && __g <= #hi) }
        }
        Pred::FitsUnsigned(name, bits) => {
            let (lo, hi) = crate::dsl::pred::unsigned_bounds(*bits);
            let src = attr_expr(name, model);
            quote! { #src.map_or(false, |__g| __g >= #lo && __g <= #hi) }
        }
    }
}

/// 单个属性在**使用点**的取值表达式（v18 S8d）。
///
/// - 核心属性（[`crate::dsl::pred::PRED_ATTRS`]）→
///   `__ac.<属性名>(&*ctx)`：
///   只有该谓词真的被求值时才算，且同一次 `lower_inst` 调用里复用（`__AC::done` 状态表）；
/// - `[pred.<名>]` 派生属性 → **生成期展开**成它自己的谓词表达式（解析期已保证
///   `expr` 只引用核心属性），得到 `Some(1/0)`——同样没有运行时名字查找；
/// - 未知属性 → `None`（恒假，与 `pred::eval` 一致；名字写错由校验器报错）。
pub(crate) fn attr_expr(name: &str, model: &IsaModel) -> TokenStream {
    if let Some(slot) = crate::dsl::pred::PRED_ATTRS.iter().position(|a| *a == name) {
        let f = format_ident!("{name}");
        let _ = slot;
        return quote! { __ac . #f(&*ctx) };
    }
    match model.derived_preds.get(name) {
        Some(pred) => {
            let inner = compile_pred_guard(pred, model);
            quote! { Some(if #inner { 1i64 } else { 0i64 }) }
        }
        None => quote! { None },
    }
}

/// 谓词属性的运行时源（v18 S8d）：**每调用一份缓存 + 每个核心属性一个按需方法**。
///
/// 与旧实现的区别（旧实现把 9 个 `let __a_* = …` 与 `let __attr = |name| match name {…}`
/// 一起发射在 `lower_inst` 里，且每次调用都先把 9 个算一遍）：
///
/// 1. **按需**：属性只在真的被谓词求值时才算——`when` 里用不到 `elem`/`iconst` 的 op
///    一次都不算；
/// 2. **无字符串分派**：谓词名在生成期已解析成具体方法调用（见 [`compile_pred_guard`]）；
/// 3. **仍只算一次**：`done` 状态表保证同一次调用内重复引用不重算；
/// 4. `op`/`args`/`results` 借进 `__AC`（都是共享引用，**不借 `ctx`**，所以后面的
///    `&mut ctx`（临时寄存器分配）不受影响），调用点因此能写得很短。
pub(crate) fn gen_lowering_attrs() -> Result<TokenStream, String> {
    let attrs = crate::dsl::pred::PRED_ATTRS;
    let n = attrs.len();
    let mut methods = Vec::with_capacity(n);
    for (i, name) in attrs.iter().enumerate() {
        let m = format_ident!("{name}");
        let slot = i;
        let body = core_attr_body(name)?;
        methods.push(quote! {
            /// 谓词属性（v18 S8d）：按需算，本次调用内算过就复用。
            #[inline]
            fn #m(&mut self, ctx: &crate::prelude::LowerCtx) -> Option<i64> {
                if !self.done[#slot] {
                    self.v[#slot] = { #body };
                    self.done[#slot] = true;
                }
                self.v[#slot]
            }
        });
    }
    Ok(quote! {
        /// 状态表与唯一属性目录等长；属性增加不受宿主整数或固定位图容量限制。
        struct __AC<'__x> {
            done: [bool; #n],
            v: [Option<i64>; #n],
            op: &'__x crate::prelude::Opcode,
            args: &'__x [crate::prelude::XReg],
            results: &'__x [crate::prelude::XReg],
        }

        impl<'__x> __AC<'__x> {
            #[inline]
            fn new(
                op: &'__x crate::prelude::Opcode,
                args: &'__x [crate::prelude::XReg],
                results: &'__x [crate::prelude::XReg],
            ) -> Self {
                Self { done: [false; #n], v: [None; #n], op, args, results }
            }

            #(#methods)*

            /// 无规则与候选规则不适用共用一份快照；诊断必须保留对象格式及 TLS 模型。
            fn missing_rule_attrs(&mut self, ctx: &crate::prelude::LowerCtx) -> String {
                let mut attrs = format!(
                    " rd={:?} rs1_width={:?} rs2_width={:?} rd_vec={:?} rs1_vec={:?} elem={:?} cond={:?} imm0={:?}",
                    self.rd(ctx), self.rs1_width(ctx), self.rs2_width(ctx),
                    self.rd_vec(ctx), self.rs1_vec(ctx), self.elem(ctx), self.cond(ctx), self.imm0(ctx),
                );
                attrs.push_str(&format!(" format={:?} relocation={:?}", ctx.object_format, ctx.relocation_model));
                if let Some(address) = ctx.current_tls {
                    attrs.push_str(&format!(" tls_model={}", address.model.name()));
                }
                attrs.push_str(&format!(
                    " args={:?} descs={:?}",
                    self.args.len(),
                    self.args.iter()
                        .map(|x| ctx.desc_of(x).map(|d| (d.ty, d.class)))
                        .collect::<Vec<_>>()
                ));
                attrs
            }
        }
    })
}

/// 核心属性的求值表达式（生成期按名字展开；`self.args`/`self.results`/`self.op`/`ctx`）。
///
/// **新增 [`crate::dsl::pred::PRED_ATTRS`] 项必须同步这里**——不同步会在生成期报错
/// （不是静默生成一个恒假的属性）。
fn core_attr_body(name: &str) -> Result<TokenStream, String> {
    Ok(match name {
        "relocation" => quote! { Some(ctx.relocation_model as i64) },
        "format" => quote! { Some(ctx.object_format.map_or(-1, |format| format as i64)) },
        "rd" => quote! {
            self.results.first().and_then(|x| ctx.desc_of(x)).map(|d| {
                if ctx.type_store.as_ref().is_some_and(|s| s.is_vector(d.ty)) {
                    (ctx.type_store.as_ref().map(|s| s.size_bytes(d.ty)).unwrap_or(0) * 8) as i64
                } else {
                    ctx.type_store.as_ref().and_then(|s| s.scalar_bits(d.ty)).unwrap_or(0) as i64
                }
            })
        },
        "rs1_width" => quote! {
            self.args.first().and_then(|x| ctx.desc_of(x)).map(|d| {
                if ctx.type_store.as_ref().is_some_and(|s| s.is_vector(d.ty)) {
                    (ctx.type_store.as_ref().map(|s| s.size_bytes(d.ty)).unwrap_or(0) * 8) as i64
                } else {
                    ctx.type_store.as_ref().and_then(|s| s.scalar_bits(d.ty)).unwrap_or(0) as i64
                }
            })
        },
        "rs2_width" => quote! {
            self.args.get(1).and_then(|x| ctx.desc_of(x)).map(|d| {
                if ctx.type_store.as_ref().is_some_and(|s| s.is_vector(d.ty)) {
                    (ctx.type_store.as_ref().map(|s| s.size_bytes(d.ty)).unwrap_or(0) * 8) as i64
                } else {
                    ctx.type_store.as_ref().and_then(|s| s.scalar_bits(d.ty)).unwrap_or(0) as i64
                }
            })
        },
        "elem" => quote! {
            self.results.first().and_then(|x| ctx.desc_of(x)).map(|d| {
                if ctx.type_store.as_ref().is_some_and(|s| s.is_vector(d.ty)) {
                    ctx.type_store
                        .as_ref()
                        .and_then(|s| s.element_type(d.ty))
                        .map(elem_id_of)
                        .unwrap_or(0)
                } else {
                    elem_id_of(d.ty)
                }
            })
        },
        // 向量大小标记（字节）：结果/实参是向量类型 → Some(size_bytes)，否则
        // None。Store 无结果（elem 恒 None）时据此区分向量 store 与标量
        //（WA-37 D3：≤16B Direct 向量值的 Load/Store 需全宽向量内存移动）。
        "rd_vec" => quote! {
            self.results.first().and_then(|x| ctx.desc_of(x)).and_then(|d| {
                ctx.type_store.as_ref().and_then(|s| {
                    if s.is_vector(d.ty) {
                        Some(s.size_bytes(d.ty) as i64)
                    } else {
                        None
                    }
                })
            })
        },
        "rs1_vec" => quote! {
            self.args.first().and_then(|x| ctx.desc_of(x)).and_then(|d| {
                ctx.type_store.as_ref().and_then(|s| {
                    if s.is_vector(d.ty) {
                        Some(s.size_bytes(d.ty) as i64)
                    } else {
                        None
                    }
                })
            })
        },
        // 比较条件走 immediate 通道（v3 S1）：宿主 lowering 把
        // `Immediate::IntCC`/`FloatCC` 折成 `IntCC::code()`/`FloatCC::code()`
        // （规范条件码 1..=10 / 1..=16，与 TOML 的 `cond` 谓词同一份映射），
        // 因此这里直接读 `current_immediates[0]` ——不再需要每 ISA 生成
        // `icmp_id`/`fcmp_id` 两张重复的数字映射表。
        "cond" => quote! {
            match self.op {
                crate::prelude::Opcode::Icmp | crate::prelude::Opcode::Fcmp => {
                    ctx.current_immediates.first().copied().map(|v| v as i64)
                }
                _ => None,
            }
        },
        // `cmp_width` 只在树型匹配的 `when` 里由宿主驱动注入；普通 op 规则无子树。
        "cmp_width" => quote! { None },
        "imm0" => quote! {
            ctx.current_immediates.first().copied().map(|v| v as i64)
        },
        "atomic_width" => quote! {
            {
                let value = match self.op {
                    crate::prelude::Opcode::AtomicLoad => self.results.first(),
                    crate::prelude::Opcode::AtomicStore => self.args.first(),
                    crate::prelude::Opcode::AtomicRmw | crate::prelude::Opcode::Cmpxchg => self.args.get(1),
                    _ => None,
                };
                value.and_then(|v| ctx.desc_of(v)).and_then(|d| {
                    ctx.type_store.as_ref().and_then(|s| {
                        // 浮点原子要先做位图合法化，不能仅因同宽就分配到整数指令。
                        let bytes = s.size_bytes(d.ty);
                        (s.is_ptr(d.ty) || (s.is_int(d.ty) && s.scalar_bits(d.ty) == Some(bytes * 8)))
                            .then_some(bytes)
                            .filter(|bytes| ctx.current_atomic.and_then(|a| a.align).is_some_and(|a| a >= *bytes))
                            .map(|bytes| i64::from(bytes) * 8)
                    })
                })
            }
        },
        "atomic_order" => quote! { ctx.current_atomic.map(|a| a.ordering as i64) },
        "atomic_failure_order" => {
            quote! { ctx.current_atomic.and_then(|a| a.failure).map(|o| o as i64) }
        }
        "atomic_acquire" => quote! { ctx.current_atomic.map(|a| i64::from(a.requires_acquire())) },
        "atomic_release" => quote! { ctx.current_atomic.map(|a| i64::from(a.requires_release())) },
        "atomic_seq_cst" => quote! { ctx.current_atomic.map(|a| i64::from(a.requires_seq_cst())) },
        "atomic_scope" => quote! { ctx.current_atomic.map(|a| a.scope as i64) },
        "tls_model" => {
            quote! { ctx.current_tls.map(|address| i64::from(address.model.wire_tag())) }
        }
        // `iconst` = 当前指令常量池解析出的**真值**（signed i64）。
        // 与 `imm0` 的区别：Iconst 的 immediate 是 `Immediate::Const(cid)`
        // （builder 统一 `insert_int` 入池），imm0 只是池索引（正数）——
        // 判断符号/大小必须用池解析值。Constant 引用恒以 cid 指向池条目。
        "iconst" => quote! {
            ctx.constant_pool.as_ref().and_then(|p| {
                p.as_i64(crate::prelude::ConstId::from_raw(ctx.current_const_index))
            })
        },
        other => {
            return Err(format!(
                "v18 S8d：核心谓词属性 `{other}` 没有对应的求值表达式——`pred::PRED_ATTRS` 新增项时必须同步 codegen/integration.rs::core_attr_body"
            ));
        }
    })
}

/// 指令存在性（按 name 精确匹配，**与操作数无关**——RET/NOP 等无操作数
/// 指令存在性必须可判定；`inst_fids` 返回空 vec 仅表示无字段，不表示
/// 指令不存在）。
pub(crate) fn inst_exists(infos: &[InstInfo], name: &str) -> bool {
    infos.iter().any(|i| i.inst.name == name)
}

/// 按指令名取操作数序字段 ident（集成层硬编码构造 Inst 用；字段名随
/// 类型化重构变化，避免各处硬编码 op{i}）。
pub(crate) fn inst_fids<'a>(infos: &'a [InstInfo], name: &str) -> Vec<&'a syn::Ident> {
    infos
        .iter()
        .find(|i| i.inst.name == name)
        .map(|i| i.operands.iter().map(|(_, fid, _, _)| fid).collect())
        .unwrap_or_default()
}

/// 按角色解析移动指令字段：返回 (src 字段名, src 操作数序号, dest 字段名,
/// dest 操作数序号)。src = 第一个 In 角色 Reg 槽；dest = 第一个 Out/InOut
/// 角色 Reg 槽。该角色语义对两种操作数序都成立：x86 的 `MOV_RM8_R64`
///（op0=In=src、op1=InOut=dest）与 riscv 的 `mv`（op0=Out=dest、op1=In=src）。
/// 调用方用 src/dest **序号**做 map_reg_field（vreg 绑定字段），不可硬编码
/// 0/1——那按 x86 方向写死在定宽 ISA（dest=op0）上会把参数移动反成
/// `mv vreg, x0`、返回值接收反成 `mv x0, src`。
pub(crate) fn inst_move_role(
    infos: &[InstInfo],
    name: &str,
) -> Option<(syn::Ident, u8, syn::Ident, u8)> {
    let info = infos.iter().find(|i| i.inst.name == name)?;
    let src = info
        .operands
        .iter()
        .enumerate()
        .find(|(_, (_, _, s, r))| *r == OperandRole::In && s.kind == OperandKind::Reg)?;
    let dest = info.operands.iter().enumerate().find(|(_, (_, _, s, r))| {
        matches!(r, OperandRole::Out | OperandRole::InOut) && s.kind == OperandKind::Reg
    })?;
    Some((src.1.1.clone(), src.0 as u8, dest.1.1.clone(), dest.0 as u8))
}

/// 按指令名取 (所有 Reg 槽字段, 所有 Imm/Label 槽字段)——@frame_alloc 等
/// 需要把"全部 reg 槽填 sp、全部 imm 槽填 frame_size"的指令（x86 的
/// `SUB64_R_IMM32` 是 2 操作数、demo 的 `ADDI16` 是 rd/rs1/imm 3 操作数）。
/// `pub(crate)`：lowering 模块（lowering.rs）复用。
pub(crate) fn inst_reg_imm_fids<'a>(
    infos: &'a [InstInfo],
    name: &str,
) -> Option<(Vec<&'a syn::Ident>, Vec<&'a syn::Ident>)> {
    let info = infos.iter().find(|i| i.inst.name == name)?;
    let regs: Vec<&syn::Ident> = info
        .operands
        .iter()
        .filter(|(_, _, s, _)| s.kind == OperandKind::Reg)
        .map(|(_, f, _, _)| f)
        .collect();
    let imms: Vec<&syn::Ident> = info
        .operands
        .iter()
        .filter(|(_, _, s, _)| matches!(s.kind, OperandKind::Imm | OperandKind::Label))
        .map(|(_, f, _, _)| f)
        .collect();
    Some((regs, imms))
}
/// **只**生成 `Reg` 枚举 + `PhysReg` impl + 三个类常量（v18 S7d）。
///
/// 这些不是"TargetMachine 集成层"的私产：`Inst` 的 Reg 字段类型就是 `Reg`，
/// 因此 `parts` 不含 `tm` 时（只要生成 encode/decode/asm）也必须发射。
/// `tm` 在时由 [`gen_integration`] 负责（保持生成物逐字节不变）。
pub fn gen_reg_enum_only(model: &IsaModel) -> Result<TokenStream, String> {
    let reg_enum = super::machine::gen_reg_enum(model)?;
    Ok(quote! {
        use forge_ir::PhysReg;
        #reg_enum
    })
}

/// 集成层的两段产物（S1.2）：`machine` 是 Reg/MachineInst/Encoder/Decoder/
/// Disasm/Assembler/ABI/FrameLowering/IsaInfo/RegInfo/TargetMachine/重定位；
/// `lowering` 是 `TargetLowering` 实现（主件 + 每条 op 的独立片段）。
pub(crate) struct IntegrationParts {
    pub machine: TokenStream,
    pub lowering: super::lowering::LoweringParts,
}

/// 生成集成层组件，按 S1.2 的落盘粒度分段。
pub(crate) fn gen_integration_parts(
    infos: &[InstInfo],
    model: &IsaModel,
    host_abi: Option<&str>,
    default_abi_target: Option<&str>,
    runtime_symbols: Option<&str>,
) -> Result<IntegrationParts, String> {
    let reg_enum = super::machine::gen_reg_enum(model)?;
    let machine_inst = super::machine::gen_machine_inst(infos, model)?;
    let encoder = super::machine::gen_encoder(infos, model)?;
    let decoder = super::machine::gen_decoder();
    let disasm = super::machine::gen_disasm(infos)?;
    let assembler = super::machine::gen_assembler(model);
    let abi = super::frame::gen_abi(model)?;
    let frame_lowering = super::frame::gen_frame_lowering(infos, model)?;
    let lowering = super::lowering::gen_lowering_parts(infos, model)?;
    let isa_info = gen_isa_info(model, infos)?;
    let reg_info = gen_reg_info(model, host_abi.is_some())?;
    // v21 W8：定宽 ISA 的重定位补丁器由谱面生成（变长 ISA 返回空 token）。
    let (reloc_patcher, reloc_patcher_method) = super::relocation::generate(infos, model)?;
    let target_machine = gen_target_machine(
        model,
        reloc_patcher_method,
        host_abi,
        default_abi_target,
        runtime_symbols,
    )?;
    let supported_ops = gen_supported_ops(model);
    let machine = quote! {
        // ── TargetMachine 集成层（迭代 5/6）──
        use forge_ir::PhysReg;
        #reg_enum
        #machine_inst
        #encoder
        #decoder
        #disasm
        #assembler
        #abi
        #frame_lowering
        #isa_info
        #reg_info
        #target_machine
        #supported_ops
        #reloc_patcher
    };
    Ok(IntegrationParts { machine, lowering })
}

// ─────────────────────── 能力集（P1-16）───────────────────────

/// P1-16：能力集单一事实源——`[[lower.<op>]].op` 唯一集（排序去重）。
///
/// forge-tests 的 `Capabilities` 由此派生（不再手写同步）；TOML 新增
/// lowering op 后矩阵用例自动转绿；Call/CallIndirect 也从声明派生，
/// ABI 包装不另建单指令角色能力表。
fn gen_supported_ops(model: &IsaModel) -> TokenStream {
    let mut ops: Vec<&str> = model.lowering.iter().map(|l| l.op.as_str()).collect();
    ops.sort_unstable();
    ops.dedup();
    let items: Vec<TokenStream> = ops.iter().map(|op| quote! { #op }).collect();
    quote! {
        /// 本 ISA TOML 声明的 lowering op 集（`[[lower.<op>]].op` 唯一集；
        /// 排序去重）。能力集单一事实源——矩阵 `Capabilities` 由此派生。
        pub const SUPPORTED_OPS: &[&str] = &[#(#items),*];
    }
}

// ─────────────────────── IsaInfo / RegInfo ───────────────────────

/// 剥离 asm 模板中的占位符声明 `{n:[slot:role]}` → `{n}`（字面段检查用；
/// 声明里的 `[`/`]` 不是内存形状，字面段的括号保留）。
pub(crate) fn strip_placeholder_decls(asm: &str) -> String {
    let mut out = String::with_capacity(asm.len());
    let mut chars = asm.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            let mut inner = String::new();
            while let Some(&d) = chars.peek() {
                if d == '}' {
                    break;
                }
                inner.push(d);
                chars.next();
            }
            chars.next(); // '}'
            // 仅保留序号部分
            let idx = inner.split(':').next().unwrap_or("").trim();
            out.push('{');
            out.push_str(idx);
            out.push('}');
        } else {
            out.push(c);
        }
    }
    out
}

/// lowering 模板操作数 token → 槽类型签名（形状消歧用）。
/// 委托占位符注册表（placeholder.rs）——分类、临时、xreg、ctor 单一事实源。
pub(crate) fn lowering_token_kind(
    op: &str,
    ph: &super::placeholder::PlaceholderTable,
) -> &'static str {
    super::placeholder::token_kind(ph, op)
}

fn gen_isa_info(model: &IsaModel, infos: &[InstInfo]) -> Result<TokenStream, String> {
    let name_str = &model.meta.name;
    let version_str = model.meta.version.as_deref().unwrap_or("");
    let mode = model.meta.mode;
    let vl = model.is_variable_length();
    let n_insts = infos.len();
    // 混合字长的指令边界由最大公约数决定，不能取最短指令或指针大小。
    // 例如 3/4 字节混合编码允许任意字节边界，2/4 字节则要求 2 字节对齐。
    let code_alignment = if model.encoding.kind == EncodingKind::PrefixScan {
        1
    } else {
        model
            .encoding_width_bytes()
            .into_iter()
            .reduce(|mut a, mut b| {
                while b != 0 {
                    (a, b) = (b, a % b);
                }
                a
            })
            .unwrap_or(1)
    };
    // 能力集按 `[encoding].kind` 三态派生（v18 S4）：
    // - fixed：单字长 → fixed_inst_size = 字长、min = max = 字长；
    // - mixed：字长集 → variable_length = true、min/max = 最窄/最宽字长；
    // - prefix_scan：逐指令变长 → min = 1、max = max_len（缺省 15）。
    let (fixed_inst_size, min_inst_len, max_inst_len): (u32, u8, u8) = match model.encoding.kind {
        EncodingKind::Fixed => {
            let b = model.inst_bytes()?;
            (b, b as u8, b as u8)
        }
        EncodingKind::Mixed => {
            let mut ws = model.encoding_width_bytes();
            if ws.is_empty() {
                ws.push(1);
            }
            (0, ws[0] as u8, ws[ws.len() - 1] as u8)
        }
        EncodingKind::PrefixScan => (0, 1, model.encoding.max_len.unwrap_or(15)),
    };
    let endian = if model.meta.endian == Endian::Big {
        quote! { forge_ir::Endianness::Big }
    } else {
        quote! { forge_ir::Endianness::Little }
    };
    Ok(quote! {
        pub struct IsaInfo;

        impl crate::machine::isa_info::IsaInfo for IsaInfo {
            fn name(&self) -> &'static str { #name_str }
            fn version(&self) -> &'static str { #version_str }
            fn address_size(&self) -> u8 { #mode }
            fn endianness(&self) -> forge_ir::Endianness { #endian }
            fn code_alignment(&self) -> u32 { #code_alignment }
            fn capabilities(&self) -> crate::machine::isa_info::IsaCapabilities {
                crate::machine::isa_info::IsaCapabilities {
                    variable_length: #vl,
                    fixed_inst_size: #fixed_inst_size,
                    prefix_layers: 1,
                    addressing_modes: &[],
                    simd_widths: &[],
                    mask_registers: false,
                    broadcast: false,
                    rounding_mode: false,
                    endianness: #endian,
                    min_inst_len: #min_inst_len,
                    max_inst_len: #max_inst_len,
                }
            }
            fn num_instructions(&self) -> usize { #n_insts }
        }
    })
}

fn gen_reg_info(model: &IsaModel, has_host_abi: bool) -> Result<TokenStream, String> {
    // 主 GPR 类 = **元数据派生**（`[meta].default_gpr_width` > 最宽已声明 GPR 组；
    // 缺 GPR 组即 Err）。历史实现锚定 `GPR(8).or(GPR(4)).unwrap_or(16)`——1 字节
    // 寄存器 ISA 两者都不存在 ⇒ 名字表为空 ⇒ sp/fp/scratch/callee_saved/clobber
    // 全部静默丢弃（最危险的写死点）。
    let gpr_main = model.main_gpr_class()?;
    let gpr_count = model.names_of(gpr_main)?.len() as u32;
    // 主浮点/向量组数量：与默认 FPR 类一致（优先 16 字节 XMM 组——ABI/SSE
    // 占位以 XMM 为基准；ZMM 等 EVEX 组不改变 num_fp_regs，否则 regalloc 会
    // 用 XMM 类分配 16-31 号越界）。riscv F32/F64 同为 32 号组；无 FPR 组 → 0。
    // v27 M2.5/S2：寄存器编号 → 汇编拼写。与 `to_str`/`FromStr` **同源**（同一份
    // `group_names`），运行时按 `to_index` 线性查找——只有内联 asm 替换占位符会走，非热路径。
    let mut reg_name_pairs = Vec::new();
    // v27 M2.5/S2b：**别名对**（`aliases = { ax = 0 }`）也要能反查——`reg_by_name`
    // 靠这两张表匹配，不走生成的 `FromStr`（跨组同名时它的先匹配规则不可靠：
    // `ax` 会落到 16 位组而不是 64 位组）。
    let mut reg_alias_pairs: Vec<proc_macro2::TokenStream> = Vec::new();
    for (reg_class, group) in &model.reg {
        let group_names = crate::dsl::shared::group_names(group)?;
        // `RegClass` 没有 ToTokens 实现 ⇒ 显式展开成构造式（四个变体都带位宽 payload）。
        let rc = quote! { #reg_class };
        if let Some(aliases) = &group.aliases {
            for (alias, idx) in aliases {
                if let Some(name) = group_names.get(*idx as usize) {
                    let reg_lit = proc_macro2::Ident::new(name, proc_macro2::Span::call_site());
                    reg_alias_pairs.push(quote::quote! { (Reg::#reg_lit, #rc, #alias) });
                }
            }
        }
        for name in group_names {
            let reg_lit = proc_macro2::Ident::new(&name, proc_macro2::Span::call_site());
            // 三元组：`to_index` 在多宽度视图 ISA 上跨组冲突（AL 与 RAX 同为 0），
            // 所以**必须连类一起**匹配。
            reg_name_pairs.push(quote::quote! { (Reg::#reg_lit, #rc, #name) });
        }
    }

    let fpr_count = match model.main_fpr_class()? {
        Some(rc) => model.names_of(rc)?.len() as u32,
        None => 0,
    };
    // 主 GPR 组寄存器名 → 物理索引（用于 sp/fp/scratch/callee_saved/clobber 引用
    // 解析）；缺组即 Err（不再 `unwrap_or_default()` 静默空表）。
    let name_to_idx = model.main_gpr_name_to_idx()?;
    // SP/FP：优先 [machine.frame].sp/.fp 声明的名字（demo "X7"/"X6" 等自定义寄存器名），
    // 否则按惯例名（"RSP"/"SP"、"RBP"/"FP"）解析。**两者都解析不到 → 生成期
    // 报错**（fail-closed）：历史实现静默回退 `from_index(idx = 0, GPR64)`，
    // 对非 x86 ISA 会构造该 ISA 根本不存在的寄存器类；1 字节寄存器 ISA 连主
    // GPR 名字表都是空的（锚点 GPR(8)/GPR(4) 都不存在）。
    let frame_sp_name = model.machine_frame().map(|f| f.sp.clone());
    let frame_fp_name = model.machine_frame().and_then(|f| f.fp.clone());
    let frame_declared = model.machine_frame().is_some();
    let (sp_expr, _) = resolve_frame_reg(
        gpr_main,
        &name_to_idx,
        frame_sp_name.as_ref(),
        ["rsp", "sp"],
        "[machine.frame].sp",
        frame_declared,
    )?;
    let (fp_expr, _) = resolve_frame_reg(
        gpr_main,
        &name_to_idx,
        frame_fp_name.as_ref(),
        ["rbp", "fp"],
        "[machine.frame].fp",
        frame_declared,
    )?;
    // 名称目录、可分配类、scratch 与固定用途使用同一模型投影。
    // 编码能力不等于分配能力；scratch 在所有共享视图中都必须排除。
    let inventory = crate::dsl::register_alloc::inventory(model)?;
    let storage_entries: Vec<_> = crate::dsl::register_alloc::topology(model)?
        .into_iter()
        .map(|storage| {
            let class = storage.class;
            let slot = storage.slot;
            let resource = storage.resource;
            let start = storage.start;
            let end = storage.end;
            let [write_start, write_end] = storage.write;
            quote! {
                (forge_ir::PReg::new(#slot, #class), forge_ir::RegStorage::new(
                    forge_ir::RegRegion::new(#resource, #start, #end),
                    forge_ir::RegRegion::new(#resource, #write_start, #write_end)))
            }
        })
        .collect();
    let gp_alloc = inventory
        .allocations
        .iter()
        .find(|a| a.class == gpr_main)
        .map(|a| a.slots.clone())
        .unwrap_or_default();
    let fpr_main = model.main_fpr_class()?;
    let fp_alloc = inventory
        .allocations
        .iter()
        .find(|a| Some(a.class) == fpr_main)
        .map(|a| a.slots.clone())
        .unwrap_or_default();
    let scratch: Vec<_> = inventory
        .scratch
        .iter()
        .map(|&(class, index)| {
            quote! { forge_ir::PReg::new(#index, #class) }
        })
        .collect();
    let register_views: Vec<_> = inventory
        .views
        .iter()
        .map(|view| {
            let name = &view.name;
            let aliases = &view.aliases;
            let class = view.class;
            let slot = view.slot;
            let pinned = view.pinned;
            let allocatable = view.allocatable;
            quote! {
                crate::machine::reg_info::RegisterView {
                    name: #name, aliases: &[#(#aliases),*],
                    physical: forge_ir::PReg::new(#slot, #class),
                    pinned: #pinned, allocatable: #allocatable,
                }
            }
        })
        .collect();
    let link_register = match inventory.link {
        Some((class, slot)) => quote! { Some(forge_ir::PReg::new(#slot, #class)) },
        None => quote! { None },
    };
    // 分配策略留在 register_alloc，生成器只发射投影结果。
    // 宽向量执行上限仍由后端能力约束，目录可见性不会自动打开执行能力。
    let wide_tiers: Vec<u16> = model
        .vector_tiers()
        .into_iter()
        .filter(|t| *t > 16)
        .collect();
    let wide_limit_expr = if has_host_abi {
        quote! {
            __forge_host_abi_factory()
                .and_then(|h| h.wide_vector_limit())
                .unwrap_or_else(|| crate::cpu::default_wide_vector_limit(__WIDE))
        }
    } else {
        quote! { crate::cpu::default_wide_vector_limit(__WIDE) }
    };
    let mut class_entries: Vec<TokenStream> = Vec::new();
    for allocation in &inventory.allocations {
        let class = allocation.class;
        let name = class.to_string();
        let width = class.bytes();
        let count = allocation.count;
        let allocatable = &allocation.slots;
        let mut caps: Vec<TokenStream> = Vec::new();
        let mut pair_of_tok: TokenStream = quote! { None };
        if let Some(group) = model.reg.get(&class) {
            let mut seen_caps = Vec::new();
            for &cap in &group.capabilities {
                if !seen_caps.contains(&cap) {
                    seen_caps.push(cap);
                    let cap_tok = match cap {
                        RegCapability::Allocatable => {
                            quote! { crate::machine::isa_info::RegCapability::Allocatable }
                        }
                        RegCapability::Value => {
                            quote! { crate::machine::isa_info::RegCapability::Value }
                        }
                        RegCapability::Address => {
                            quote! { crate::machine::isa_info::RegCapability::Address }
                        }
                        RegCapability::Predicate => {
                            quote! { crate::machine::isa_info::RegCapability::Predicate }
                        }
                        RegCapability::Flags => {
                            quote! { crate::machine::isa_info::RegCapability::Flags }
                        }
                        RegCapability::Special => {
                            quote! { crate::machine::isa_info::RegCapability::Special }
                        }
                    };
                    caps.push(cap_tok);
                }
            }
            if let Some(member) = &group.pair_of {
                pair_of_tok = quote! { Some(#member) };
            }
        }
        class_entries.push(quote! {
            crate::machine::isa_info::RegisterClassInfo {
                name: #name, count: #count as u16, width: #width, prefix: "",
                reg_class: #class, allocatable: vec![#(#allocatable),*],
                capabilities: &[#(#caps),*],
                pair_of: #pair_of_tok,
            }
        });
    }
    let asm_register_classes = super::asm_registers::generate(model, &inventory)?;
    Ok(quote! {
        pub struct RegInfo;

        impl crate::machine::reg_info::TargetRegInfo for RegInfo {
            type Reg = Reg;

            #asm_register_classes

            fn register_views(&self) -> Vec<crate::machine::reg_info::RegisterView> {
                vec![#(#register_views),*]
            }
            fn register_topology(&self) -> forge_ir::RegTopology {
                forge_ir::RegTopology::new([#(#storage_entries),*])
                    .expect("validated target register topology")
            }
            fn link_register(&self) -> Option<forge_ir::PReg> { #link_register }
            fn num_gp_regs(&self) -> u32 { #gpr_count }
            fn num_fp_regs(&self) -> u32 { #fpr_count }
            fn register_classes(
                &self,
            ) -> Vec<crate::machine::isa_info::RegisterClassInfo> {
                vec![#(#class_entries),*]
            }
            fn default_gpr_class(&self) -> forge_ir::RegClass { __DEFAULT_GPR_CLASS }
            fn default_fpr_class(&self) -> forge_ir::RegClass { __DEFAULT_FPR_CLASS }
            /// v27 M2.5/S2b：汇编拼写 → 寄存器编号（显式寄存器名用；`FromStr` 与
            /// 汇编器同源，类由 `PhysReg::class` 回验）。
            fn reg_by_name(&self, name: &str, class: forge_ir::RegClass) -> Option<u32> {
                // 主名 + 别名一起扫，**大小写不敏感**、类必须一致。
                [#(#reg_name_pairs),*]
                    .into_iter()
                    .chain([#(#reg_alias_pairs),*])
                    .find(|(_, c, n)| *c == class && n.eq_ignore_ascii_case(name))
                    .map(|(r, _, _)| <Reg as forge_ir::PhysReg>::to_index(r))
            }
            /// v27 M2.5/S2：寄存器编号 + 类 → 汇编文本拼写（内联 asm 替换占位符用）。
            fn reg_name(&self, reg: u32, class: forge_ir::RegClass) -> Option<&'static str> {
                [#(#reg_name_pairs),*]
                    .into_iter()
                    .find(|(r, c, _)| {
                        <Reg as forge_ir::PhysReg>::to_index(*r) == reg && *c == class
                    })
                    .map(|(_, _, n)| n)
            }
            fn addr_class(&self) -> forge_ir::RegClass { __ADDR_CLASS }
            fn value_gpr_class(&self) -> forge_ir::RegClass { __VALUE_GPR_CLASS }
            fn value_fpr_class(&self) -> forge_ir::RegClass { __VALUE_FPR_CLASS }
            fn slot_bytes(&self) -> u16 { __SLOT_BYTES }
            fn vector_tiers(&self) -> &[u16] { &__VECTOR_TIERS }
            /// **>16B 的宽向量档位**：由谱申报的 `[meta].vector_tiers` 与后端可选的
            /// `HostAbi::wide_vector_limit` 宿主探针相交，公共运行时不硬编码任何 ISA 特性名。
            fn wide_vector_bytes(&self) -> &'static [u16] {
                const __WIDE: &[u16] = &[#(#wide_tiers),*];
                crate::machine::reg_info::wide_vectors_upto(
                    __WIDE,
                    #wide_limit_expr,
                )
            }
            fn class_for_type(&self, ty: forge_ir::TypeId, types: &forge_ir::TypeStore) -> Option<forge_ir::RegClass> {
                // ① `[types]` 显式映射（ISA 数据，优先）；② 通用值池规则。
                for (t, rc) in __TYPE_MAP {
                    if t == ty {
                        return Some(rc);
                    }
                }
                // 地址类是目标事实；不能用 TypeId::PTR 的历史 64 位缺省猜测。
                if types.is_ptr(ty) {
                    return Some(__ADDR_CLASS);
                }
                crate::machine::reg_info::class_for_type_in_pool(
                    ty,
                    types,
                    __VALUE_GPR_CLASS,
                    __VALUE_FPR_POOL,
                    &__VECTOR_TIERS,
                )
            }
            fn type_map(&self) -> &'static [(forge_ir::TypeId, forge_ir::RegClass)] {
                &__TYPE_MAP
            }
            fn sp_reg(&self) -> forge_ir::FrameAccess<Self::Reg> {
                forge_ir::FrameAccess::Register(#sp_expr)
            }
            fn fp_reg(&self) -> Option<Self::Reg> {
                Some(#fp_expr)
            }
            fn allocatable_gp_order(&self) -> Vec<u32> {
                vec![#(#gp_alloc),*]
            }
            fn allocatable_fp_order(&self) -> Vec<u32> {
                vec![#(#fp_alloc),*]
            }
            fn scratch_regs(&self) -> Vec<forge_ir::PReg> {
                vec![#(#scratch),*]
            }
            fn callee_saved(&self) -> Vec<u32> {
                Vec::new()
            }
        }
    })
}

/// 解析 `[machine.frame].sp/.fp`：显式名字 > 惯例名（大小写不敏感）。
///
/// 规则（fail-closed 与兼容并重）：
/// - 显式声明了名字 → 必须能在主 GPR 组内解析，否则 `Err`（拼写错误不再静默
///   落回索引 0）；
/// - 未声明 → 惯例名（`RSP`/`SP`、`RBP`/`FP`）；
/// - 仍未命中且 `[machine.frame]` **已声明** → `Err`（配了帧却没有可用的 sp/fp）；
/// - 未声明 `[machine.frame]`（纯寄存器夹具 / 无帧 ISA）→ 索引 0 占位，类用元数据
///   派生的 `__DEFAULT_GPR_CLASS`（历史实现写死 `GPR64` ⇒ 非 x86 ISA 会构造
///   一个该 ISA 根本不存在的类）。
fn resolve_frame_reg(
    main_group: RegClass,
    name_to_idx: &std::collections::HashMap<String, u32>,
    declared: Option<&String>,
    conventional: [&str; 2],
    key: &str,
    frame_declared: bool,
) -> Result<(TokenStream, u32), String> {
    // 显式声明优先**且唯一**：声明了却解析不到 → 直接报错，不用惯例名顶替
    // （否则 `sp = "EAX"`（在别的组）会被静默换成 RSP——与本文档字符串相反）。
    if let Some((n, i)) = declared.and_then(|n| name_to_idx.get(n.as_str()).map(|&i| (n, i))) {
        let ident = format_ident!("{n}");
        return Ok((quote! { Reg::#ident }, i));
    }
    if let Some(n) = declared {
        return Err(format!(
            "{key}: 声明为 \"{n}\" 但不在 [reg.{main_group}] 组内——请改成该组内的寄存器名（生成期 fail-closed：不再回退到索引 0 的 x86 缺省类）"
        ));
    }
    // 未声明 → 惯例名（RSP/SP、RBP/FP）。
    if let Some((n, &i)) = name_to_idx
        .iter()
        .find(|(n, _)| conventional.iter().any(|c| n.eq_ignore_ascii_case(c)))
    {
        let ident = format_ident!("{n}");
        return Ok((quote! { Reg::#ident }, i));
    }
    if frame_declared {
        return Err(format!(
            "{key}: 未声明，且惯例名 {conventional:?} 不在 [reg.{main_group}] 组内——请在 [machine.frame] 显式声明该寄存器在 TOML 中的名字（生成期 fail-closed：不再回退到索引 0 的 x86 缺省类）"
        ));
    }
    // 未声明 [machine.frame]：索引 0 占位（类由元数据派生，指向真实存在的主 GPR 寄存器）。
    Ok((
        quote! { <Reg as forge_ir::PhysReg>::from_index(0, __DEFAULT_GPR_CLASS) },
        0,
    ))
}

// ─────────────────────── TargetMachine ───────────────────────

fn gen_target_machine(
    model: &IsaModel,
    reloc_patcher_method: TokenStream,
    host_abi: Option<&str>,
    default_abi_target: Option<&str>,
    runtime_symbols: Option<&str>,
) -> Result<TokenStream, String> {
    let default_target_method = default_abi_target.map(|_| {
        quote! {
            fn default_abi_target(&self) -> Option<forge_ir::TargetTriple> {
                __forge_default_abi_target_factory()
            }
        }
    });
    let runtime_symbols_method = runtime_symbols.map(|_| quote! {
        fn runtime_symbols(&self) -> Option<std::sync::Arc<crate::machine::runtime_symbols::RuntimeSymbols>> {
            __forge_runtime_symbols_factory()
        }
    });
    let host_abi_method = match host_abi {
        Some(_) => {
            // 用户路径必须保留原样，不能参与下面的 crate → runtime 根路径改写。
            // 在 expand_loaded 完成公共路径重写后注入实际工厂调用。
            quote! {
                fn host_abi(&self) -> Option<std::sync::Arc<crate::machine::host::HostAbi>> {
                    __forge_host_abi_factory()
                }
            }
        }
        None => TokenStream::new(),
    };
    // 指令能力由具体搬运、帧与 lowering 入口按操作数验证，不生成按类别取
    // 最大宽度的第二份目录；控制流角色也没有可用地址宽度代替的“搬运位宽”。
    // 目标机原生整数位宽（v27 M5 · 任意位宽整数的"最近位宽补位"依据）。
    // 空集合保留“未声明计算能力”，不能将汇编谱或窄目标默认为 64 位机器。
    let machine_sec = model.machine.as_ref();
    let int_widths: Vec<u16> = machine_sec
        .map(|m| m.int_widths.clone())
        .unwrap_or_default();
    let int_widths_vals: Vec<proc_macro2::TokenStream> =
        int_widths.iter().map(|w| quote! { #w }).collect();
    let multiword_carry = machine_sec.map(|m| m.multiword_carry).unwrap_or(false);
    Ok(quote! {
        #[derive(Clone)]
        pub struct TargetMachine {
            isa_info: std::sync::Arc<dyn crate::machine::isa_info::IsaInfo>,
            reg_info: std::sync::Arc<dyn crate::machine::reg_info::TargetRegInfo<Reg = Reg>>,
            abi: std::sync::Arc<dyn crate::machine::abi::TargetABI<Reg = Reg>>,
            lowering: std::sync::Arc<dyn crate::machine::lowering::TargetLowering<Inst = Inst>>,
            encoder: std::sync::Arc<dyn crate::machine::encoder::TargetEncoder<Inst = Inst>>,
            frame_lowering: std::sync::Arc<dyn crate::machine::frame::TargetFrameLowering<Inst = Inst>>,
            disassembler: std::sync::Arc<dyn crate::machine::disasm::TargetDisassembler<Inst = Inst>>,
            assembler: std::sync::Arc<dyn crate::machine::assembler::TargetAssembler<Inst = Inst>>,
            decoder: std::sync::Arc<dyn crate::machine::decoder::TargetDecoder<Inst = Inst>>,
        }

        impl TargetMachine {
            pub fn new() -> Self {
                Self {
                    isa_info: std::sync::Arc::new(IsaInfo),
                    reg_info: std::sync::Arc::new(RegInfo),
                    abi: std::sync::Arc::new(ABI),
                    lowering: std::sync::Arc::new(Lowering),
                    encoder: std::sync::Arc::new(Encoder),
                    frame_lowering: std::sync::Arc::new(FrameLowering),
                    disassembler: std::sync::Arc::new(Disassembler),
                    assembler: std::sync::Arc::new(Assembler),
                    decoder: std::sync::Arc::new(Decoder),
                }
            }

            pub fn new_arc() -> std::sync::Arc<Self> {
                std::sync::Arc::new(Self::new())
            }
        }

        impl crate::machine::target::TargetMachine for TargetMachine {
            type Inst = Inst;
            type Reg = Reg;

            fn isa_info(&self) -> &std::sync::Arc<dyn crate::machine::isa_info::IsaInfo> { &self.isa_info }
            fn reg_info(&self) -> &std::sync::Arc<dyn crate::machine::reg_info::TargetRegInfo<Reg = Self::Reg>> { &self.reg_info }
            fn abi(&self) -> &std::sync::Arc<dyn crate::machine::abi::TargetABI<Reg = Self::Reg>> { &self.abi }
            fn lowering(&self) -> &std::sync::Arc<dyn crate::machine::lowering::TargetLowering<Inst = Self::Inst>> { &self.lowering }
            fn encoder(&self) -> &std::sync::Arc<dyn crate::machine::encoder::TargetEncoder<Inst = Self::Inst>> { &self.encoder }
            fn frame_lowering(&self) -> &std::sync::Arc<dyn crate::machine::frame::TargetFrameLowering<Inst = Self::Inst>> { &self.frame_lowering }
            fn disassembler(&self) -> Option<&std::sync::Arc<dyn crate::machine::disasm::TargetDisassembler<Inst = Self::Inst>>> { Some(&self.disassembler) }
            fn assembler(&self) -> Option<&std::sync::Arc<dyn crate::machine::assembler::TargetAssembler<Inst = Self::Inst>>> { Some(&self.assembler) }
            fn decoder(&self) -> Option<&std::sync::Arc<dyn crate::machine::decoder::TargetDecoder<Inst = Self::Inst>>> { Some(&self.decoder) }

            #reloc_patcher_method
            #host_abi_method
            #default_target_method
            #runtime_symbols_method

            /// 目标机原生支持的整数位宽（升序）——legalize 的"最近位宽补位"依据。
            /// 来源：`[machine] int_widths`；未声明时为空，编译请求明确拒绝。
            fn int_widths(&self) -> &[u16] {
                &[#(#int_widths_vals),*]
            }

            /// 是否有原生进位/借位指令（`[machine] multiword_carry`；x86 的 ADC/SBB = true）。
            fn multiword_carry(&self) -> bool {
                #multiword_carry
            }
        }

    })
}

/// 内存模板解析结果：除 `MemRef` 构造表达式外，若基址或变址绑定了虚拟寄存器占位符
/// （如 `[{0}+{1}*2]`、`[{0}+{1}+8]`），同时返回对应的 `XReg` 表达式供分配器着色回填。
pub(crate) struct MemTemplateBind {
    pub expr: TokenStream,
    pub base_xreg: Option<TokenStream>,
    pub index_xreg: Option<TokenStream>,
}

/// 解析 lowering 模板中的通用寻址表达式 `[base + index*scale + disp]`，
/// 支持物理寄存器、帧偏移占位符以及虚拟寄存器占位符 `{N}`。
pub(crate) fn parse_mem_template_vreg(
    text: &str,
    ctx: &str,
    slot: &crate::dsl::model::OperandSlot,
    ph: &super::placeholder::PlaceholderTable,
) -> Result<MemTemplateBind, String> {
    let t = text.trim().trim_start_matches('[').trim_end_matches(']');
    // 占位符注册表是**唯一**的偏移符号语义来源（`{off}`/`{alloca}` 等）。
    let sym = |name: &str| super::placeholder::ctor_for(ph, name, slot);
    // 按顶层 `+` / `-` 切分寻址项（跳过 `{...}` 内部，保留负号）。
    let mut terms: Vec<(bool, String)> = Vec::new();
    let mut cur = String::new();
    let mut neg = false;
    let mut depth = 0u32;
    for ch in t.chars() {
        match ch {
            '{' => {
                depth += 1;
                cur.push(ch);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            '+' | '-' if depth == 0 => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    terms.push((neg, trimmed.to_string()));
                }
                cur.clear();
                neg = ch == '-';
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        terms.push((neg, trimmed.to_string()));
    }

    let mut base_expr: Option<TokenStream> = None;
    let mut base_xreg: Option<TokenStream> = None;
    let mut index_expr: Option<TokenStream> = None;
    let mut index_xreg: Option<TokenStream> = None;
    let mut scale_val: u8 = 1;
    let mut disp_expr: Option<TokenStream> = None;

    let resolve_reg = |tok: &str| -> (TokenStream, Option<TokenStream>) {
        if super::placeholder::kind_matches(ph, tok, crate::dsl::model::OperandKind::Reg) {
            let xr = super::placeholder::xreg_for(ph, tok);
            if xr.to_string() != "0u32" {
                return (
                    quote! { <Reg as forge_ir::PhysReg>::from_index(0, __ADDR_CLASS) },
                    Some(xr),
                );
            }
        }
        if let Some(e) = sym(tok) {
            return (e, None);
        }
        let reg = format_ident!("{tok}");
        (quote! { Reg::#reg }, None)
    };

    for (is_neg, term) in terms {
        if let Some((lhs, rhs)) = term.split_once('*') {
            if is_neg {
                return Err(format!("{ctx}: mem index '{term}' 不支持负缩放"));
            }
            let sc: u8 = rhs
                .trim()
                .parse()
                .map_err(|_| format!("{ctx}: mem scale '{}' 必须是 1/2/4/8", rhs.trim()))?;
            if !matches!(sc, 1 | 2 | 4 | 8) {
                return Err(format!("{ctx}: mem scale '{sc}' 必须是 1/2/4/8"));
            }
            let (ie, ix) = resolve_reg(lhs.trim());
            index_expr = Some(ie);
            index_xreg = ix;
            scale_val = sc;
            continue;
        }
        let signed_term = if is_neg {
            format!("-{term}")
        } else {
            term.clone()
        };
        if let Ok(v) = signed_term.parse::<i64>() {
            disp_expr = Some(quote! { #v });
            continue;
        }
        // 若不是寄存器占位符，先查偏移/帧占位符（`{off}`/`{alloca}` 等）。
        if !super::placeholder::kind_matches(ph, &term, crate::dsl::model::OperandKind::Reg)
            && let Some(e) = sym(&term)
        {
            if is_neg {
                disp_expr = Some(quote! { -(#e) });
            } else if base_expr.is_none()
                && term.starts_with('{')
                && matches!(term.as_str(), "{fp}" | "{sp}")
            {
                base_expr = Some(e);
            } else if disp_expr.is_none() && base_expr.is_some() {
                disp_expr = Some(e);
            } else {
                base_expr = Some(e);
            }
            continue;
        }
        if is_neg {
            return Err(format!("{ctx}: mem disp '-{term}' 无法解析"));
        }
        let (re, rx) = resolve_reg(&term);
        if base_expr.is_none() {
            base_expr = Some(re);
            base_xreg = rx;
        } else if index_expr.is_none() {
            index_expr = Some(re);
            index_xreg = rx;
            scale_val = 1;
        } else {
            return Err(format!("{ctx}: mem 表达式 '{text}' 包含多余项 '{term}'"));
        }
    }

    let base = match base_expr {
        Some(b) => quote! { Some(#b) },
        None => quote! { None },
    };
    let index = match index_expr {
        Some(idx) => quote! { Some(#idx) },
        None => quote! { None },
    };
    let disp = disp_expr.unwrap_or_else(|| quote! { 0i64 });
    Ok(MemTemplateBind {
        expr: quote! { MemRef { base: #base, disp: #disp, index: #index, scale: #scale_val } },
        base_xreg,
        index_xreg,
    })
}

/// 从 lowering 模板收集写死的物理寄存器（RAX/RDX 等，非 {占位符}）→
/// clobber 列表（物理索引, RegClass）。regalloc 在本指令点避开。
pub(crate) fn collect_phys_clobbers(
    insts: &[String],
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<Vec<TokenStream>, String> {
    let mut registers = std::collections::BTreeMap::new();
    for &class in model.reg.keys() {
        for (name, index) in model.name_to_idx(class)? {
            registers.insert(name, (class, index));
        }
    }
    let mut out: Vec<TokenStream> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for t in insts {
        for part in t.split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')') {
            let part = part.trim();
            if part.is_empty() || part.starts_with('{') || part.starts_with('@') {
                continue;
            }
            // 只收集**解析得到**的物理寄存器名；其余 token 是助记符/语法
            //（如 `[sp + N]` 的 `sp`、`lock`、`byte`）——自由模板无法逐 token
            // 判类，故名称正确性由 `validate_widths` 在**结构化字段**上把关
            //（[abi] 的 sp/fp/scratch/reserved/callee_saved/ret_regs/…），
            // 不在这里猜。类和编号来自同一份寄存器声明。
            if let Some(&(class, idx)) = registers.get(part)
                && seen.insert(part.to_uppercase())
            {
                out.push(quote! { forge_ir::RegClobber::all(#idx, #class) });
            }
        }
    }
    let _ = infos;
    Ok(out)
}

#[cfg(test)]
mod alignment_tests {
    use super::*;

    #[test]
    fn generated_code_alignment_follows_encoding_not_address_size() {
        let mut model = crate::dsl::parse(include_str!(
            "../../../../../backend/forge-codegen/tests/isa/demo_mixed16_32.toml"
        ))
        .unwrap();
        for pointer_bits in [8, 16, 32, 64, 128] {
            model.meta.mode = pointer_bits;
            for (kind, widths, fixed, expected) in [
                (EncodingKind::Mixed, vec![16, 32], None, 2u32),
                (EncodingKind::Mixed, vec![24, 32], None, 1),
                (EncodingKind::Fixed, vec![], Some(24), 3),
                (EncodingKind::Fixed, vec![], Some(100), 13),
                (EncodingKind::PrefixScan, vec![], None, 1),
            ] {
                model.encoding.kind = kind;
                model.encoding.widths = widths;
                model.encoding.bits = fixed;
                let code = gen_isa_info(&model, &[]).unwrap().to_string();
                let expected = quote! { fn code_alignment(&self) -> u32 { #expected } }.to_string();
                assert!(code.contains(&expected), "{pointer_bits}: {code}");
            }
        }
    }
}
