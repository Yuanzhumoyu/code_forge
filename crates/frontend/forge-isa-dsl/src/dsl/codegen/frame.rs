//! TargetABI / TargetFrameLowering / emit 伪指令（@frame_alloc 等）生成。
//!
//! 从 `integration.rs` 拆分（原 1258-2069 行）。复用父模块的 `InstInfo`、
//! `pascal_ident`（codegen）与 integration 工具（inst_fids/inst_reg_imm_fids）
//! 以及模型类型；**搬运指令由 `super::moves::MoveTable` 从 `data_width` +
//! 操作数结构派生**（v20 V8），不再有 `gpr_mov`/`fpr_mov`/… 手写角色。

use super::super::model::*;
use super::integration::{inst_exists, inst_fids, inst_move_role, inst_reg_imm_fids};
use super::lowering::role_name;
use super::moves::MoveTable;
use super::{InstInfo, pascal_ident};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
mod cfi;
mod fixed;
mod probe;
mod receive;
mod saved;
mod template;
mod transfer;

// ─────────────────────── TargetABI ───────────────────────

/// 入口：`pub(crate)` 由 `integration::gen_integration()` 调用。
pub(crate) fn gen_abi(model: &IsaModel) -> Result<TokenStream, String> {
    // [abi] → arg_regs（按 arg_class 顺序：int 类在前，其余 class 依次）。
    // ABI 计划是调用点对齐的唯一来源；机器仅声明调用指令的实际压栈量。
    let call_push = model.machine_frame().map_or(0, |f| f.call_push_bytes);
    // 位置计数规则 = **机器事实**（v20 A5-3，原 `[abi].arg_slot`）：
    // `[machine].arg_place`（x86 = by-position、其余 = by-class）。约定侧的正式位置是
    // `AbiRules::position`（进 plan 的 `AbiPlan::position`）。
    let arg_placement_toks: TokenStream = match model.machine_arg_slot() {
        crate::dsl::model::ArgSlot::ByPosition => {
            quote! { crate::machine::abi::ArgPlacement::ByPosition }
        }
        crate::dsl::model::ArgSlot::ByClass => {
            quote! { crate::machine::abi::ArgPlacement::ByClass }
        }
    };
    // 参数/返回寄存器：v20 A5-3 起谱面不再声明（`[abi].arg_class`/`[abi].ret_regs`
    // 已删除）——落点由 plan 给，这两个 trait 方法走缺省实现（空表）。
    let arg_regs: Vec<TokenStream> = Vec::new();
    let int_arg_slot_count: usize = 0;
    // by-ref 策略：`strategy = "by-ref"` + `limit`（位）→ 超过该位宽的向量按引用
    // 传参（阈值字节 = limit/8；x86 声明 128 位 → 16 字节）。解析与校验统一在
    // `IsaModel::vector_by_ref_limit_bytes`（生成期 Err：非 8 的倍数）。
    let by_ref_limit = model.vector_by_ref_limit_bytes()?;
    let by_ref_toks: TokenStream = match by_ref_limit {
        Some(b) => quote! { Some(#b as u32) },
        None => quote! { None },
    };
    // 帧机制只携带布局种类与调用压栈量。固定保存义务由 FrameLowering 提供，
    // 实际占用从物理视图、搬运对齐与入口 SP 余数统一计算。
    let layout = model.machine_frame().map(|f| f.layout).unwrap_or_default();
    let layout_kind_toks: TokenStream = match layout {
        crate::dsl::model::LayoutMode::FpInside => {
            quote! { crate::machine::abi::FrameLayoutKind::Inside }
        }
        crate::dsl::model::LayoutMode::FpOutside => {
            quote! { crate::machine::abi::FrameLayoutKind::Outside }
        }
    };
    // 若没有 arg_class（或 regs 空）→ 空 arg_regs（集成层仍可组装）。
    Ok(quote! {
        pub struct ABI;

        impl crate::machine::abi::TargetABI for ABI {
            type Reg = Reg;

            fn arg_regs(&self) -> Vec<Self::Reg> {
                vec![#(#arg_regs),*]
            }
            fn vector_by_ref_limit(&self) -> Option<u32> { #by_ref_toks }
            fn frame_layout(&self) -> crate::machine::abi::FrameLayout {
                crate::machine::abi::FrameLayout {
                    call_push_bytes: #call_push,
                    kind: #layout_kind_toks,
                }
            }
            fn int_arg_slot_count(&self) -> usize { #int_arg_slot_count }
            fn arg_placement(&self) -> crate::machine::abi::ArgPlacement {
                #arg_placement_toks
            }
        }
    })
}

// ─────────────────────── TargetFrameLowering ───────────────────────

/// 跳转指令 dest 槽的寄存器类（元数据：槽声明的 class；多类/未声明 → 主 GPR
/// 类常量 `__DEFAULT_GPR_CLASS`）。历史实现写死 `GPR(64)`——非 x86 ISA 的
/// 零寄存器（riscv x0）宽度不同 ⇒ 会构造出该 ISA 不存在的类。
fn jump_dest_class(
    model: &IsaModel,
    infos: &[InstInfo],
    inst_name: &str,
    fid: &syn::Ident,
) -> TokenStream {
    let slot = infos
        .iter()
        .find(|i| i.inst.name == inst_name)
        .and_then(|i| i.operands.iter().find(|(_, f, _, _)| f == fid))
        .map(|(_, _, slot, _)| *slot);
    match slot.and_then(|s| s.class()) {
        Some(c) => quote! { #c },
        None => {
            let _ = model;
            quote! { __DEFAULT_GPR_CLASS }
        }
    }
}

/// 入口：`pub(crate)` 由 `integration::gen_integration()` 调用。
pub(crate) fn gen_frame_lowering(
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<TokenStream, String> {
    // 序/尾声：由生成器按机器事实 + 角色生成（谱里不再有模板/伪指令）。
    super::frame_address::validate(model, infos)?;
    let prologue_toks = gen_frame_sequence(infos, model, true)?;
    let epilogue_toks = gen_frame_sequence(infos, model, false)?;

    // 独立尾声标签：缺省 true（x86 语义：return block 经 epilogue_jump 跳到
    // 统一尾声）。定宽 ISA 无 JMP 指令时可设 false（[emit].epilogue_label）：
    // 每个 return block 不发 jump，由发射器就地生成完整尾声，支持任意块布局和多返回。
    let needs_epilogue_label = model
        .emit
        .as_ref()
        .and_then(|e| e.epilogue_label)
        .unwrap_or(true);

    // 文本对齐（缺省 = 现状：函数对齐 1、热循环对齐关闭、无填充）。这些是 ISA 数据，
    // 生成器只按声明生成访问器；无声明时逐项等于 trait 缺省，机器码不变。
    let function_align = model
        .emit
        .as_ref()
        .and_then(|t| t.function_align)
        .unwrap_or(1);
    let loop_align = model.emit.as_ref().and_then(|t| t.loop_align).unwrap_or(0);
    let align_budget = model
        .emit
        .as_ref()
        .and_then(|t| t.align_budget)
        .unwrap_or(4096);
    let align_fill: Vec<u8> = model
        .emit
        .as_ref()
        .and_then(|t| t.align_fill.clone())
        .unwrap_or_default();
    let align_fill_lits: Vec<proc_macro2::Literal> = align_fill
        .iter()
        .map(|b| proc_macro2::Literal::u8_unsuffixed(*b))
        .collect();

    // 尾声跳转指令：角色 `epilogue_jump`，缺省回退 `jump`（多数 ISA 两者同一条）。
    // v14 是 `[emit].epilogue_jump_inst` / `[abi].jump_inst` 两个名指针 + 按 ISA
    // 形态猜的默认名（变长 → JMP_REL32、定宽 → JAL）。
    let jump_inst = role_name(infos, Role::EpilogueJump)
        .or_else(|_| role_name(infos, Role::Jump))
        .unwrap_or_default();
    // 尾声跳转统一走 encoder：jump_inst 指令存在即可（`inst_exists`，
    // 与操作数无关）。变长（x86 JMP_REL32）label 槽 = 尾部 imm → encoder
    // 发 REL4 fixup（与旧手写 0xE9+use_label_at 字节等价）；定宽（riscv
    // JAL）label 槽 = 位段 → Relative(4,0) fixup（patcher 重排）。**不按
    // 指令名判断形态**——变长/定宽由 `[meta].variable_length` 决定。
    let jump_f = inst_fids(infos, &jump_inst);
    let has_jump = inst_exists(infos, &jump_inst);
    let jump_vn = crate::dsl::codegen::pascal_ident(&jump_inst);
    let jmp_rel = jump_f
        .first()
        .map(|f| (*f).clone())
        .unwrap_or_else(|| format_ident!("target"));
    // v21 W6：**不再按字段个数猜** —— 用**声明数据**判定形态：jump 指令若有 `Reg` 类
    // 操作数（riscv `JAL dst, target`）⇒ 需要填 dest；否则是单 label 槽（x86 `JMP_REL32 target`）。
    let jump_kinds: Vec<crate::dsl::model::OperandKind> = infos
        .iter()
        .find(|i| i.inst.name == jump_inst)
        .map(|i| i.operands.iter().map(|(_, _, s, _)| s.kind).collect())
        .unwrap_or_default();
    let jump_has_dest = jump_kinds
        .iter()
        .any(|k| matches!(k, crate::dsl::model::OperandKind::Reg));
    let jump_label_idx = jump_kinds
        .iter()
        .position(|k| !matches!(k, crate::dsl::model::OperandKind::Reg));
    let (jal_dest, jal_target) = match (jump_has_dest, jump_label_idx, jump_f.len()) {
        (true, Some(j), n) if j < n => (jump_f[0].clone(), jump_f[j].clone()),
        _ => (format_ident!("dest"), format_ident!("target")),
    };
    let epilogue_jump_body: TokenStream = if has_jump && model.is_prefix_scan() {
        quote! {
            // 变长（x86 JMP_REL32 语义）：label 槽 = 块号 → encoder 编码 +
            // use_label_at（REL4 fixup = 指令末尾 rel32 占位）。
            let inst = Inst::#jump_vn { #jmp_rel: epilogue_block.id() as i64 };
            sink.check_instruction(&inst).map_err(|error| crate::IrError::Emit(error.to_string()))?;
            encoder.encode(&inst, reg_map, sink).map_err(|e| {
                crate::IrError::Internal(format!("epilogue jump encode: {e}"))
            })?;
            Ok(())
        }
    } else if has_jump && jump_has_dest {
        // 定宽（riscv JAL 语义）：jal x0, epilogue_block——label 槽 = 块号
        // → encoder 编码时 use_label_at（定宽 fixup = 指令起始；位段重排由
        // patcher）。dest 用该槽声明的类（缺省 = 主 GPR 类，元数据派生，
        // 不写死 x86 的 GPR64）。
        let jal_dest_cls = jump_dest_class(model, infos, &jump_inst, &jal_dest);
        quote! {
            let inst = Inst::#jump_vn {
                #jal_dest: Reg::from_index(0, #jal_dest_cls),
                #jal_target: epilogue_block.id() as i64,
            };
            sink.check_instruction(&inst).map_err(|error| crate::IrError::Emit(error.to_string()))?;
            encoder.encode(&inst, reg_map, sink).map_err(|e| {
                crate::IrError::Internal(format!("epilogue jump encode: {e}"))
            })?;
            Ok(())
        }
    } else if has_jump {
        quote! {
            // 定宽 bare 跳（arm64 B 语义：仅 label 槽，无 dest 寄存器）：
            // b epilogue_block——label 槽 = 块号 → encoder 定宽 fixup
            // Relative(4,0)，位段重排由生成的重定位补丁器（imm26）。
            let inst = Inst::#jump_vn { #jmp_rel: epilogue_block.id() as i64 };
            sink.check_instruction(&inst).map_err(|error| crate::IrError::Emit(error.to_string()))?;
            encoder.encode(&inst, reg_map, sink).map_err(|e| {
                crate::IrError::Internal(format!("epilogue jump encode: {e}"))
            })?;
            Ok(())
        }
    } else {
        quote! {
            Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING",
                "epilogue jump: 本 ISA 未声明 roles = [\"jump\"]/[\"epilogue_jump\"] 的指令",
            ))
        }
    };

    // spill load/store：`{0}` = 寄存器、`{1}` = 帧偏移、基址来自模板 base。
    // 模板未声明 base 时取 [machine.frame].fp（x86 RBP / riscv X8 / arm64 X29）——
    // 正是帧指针语义。**fp 也未声明 → 生成期 Err**（历史实现回退字面量
    // `"RBP"`：非 x86 ISA 会生成一个不存在的寄存器名）。仅在"存在未声明 base
    // 的溢出模板"时才要求该键——完全没有 spill 的 ISA（如纯算术夹具）不受影响。
    let needs_default_base = model.spill.values().any(|t| t.base.is_none());
    let default_base = match model.machine_frame().and_then(|fr| fr.fp.clone()) {
        Some(fp) => fp,
        None if needs_default_base => {
            return Err(
                "[machine.spill.*]: 存在未声明 base 的溢出模板，但 [machine.frame].fp 缺失——spill 基址缺省取帧指针，不能回退 x86 的 \"RBP\"（生成期 fail-closed：请声明 [machine.frame].fp 或在每个 [machine.spill.*] 显式写 base）"
                    .to_string(),
            );
        }
        // 所有模板都自带 base（或无 spill 模板）：该缺省值不会被使用。
        None => String::new(),
    };
    let _ = default_base;
    let transfer_helpers = transfer::helpers(model, infos)?;
    let saved_alignment = saved::alignment(model)?;
    let fixed_registers = fixed::declaration(model, infos)?;
    let stack_growth_tok = match model
        .machine_frame()
        .map(|f| f.stack_growth)
        .unwrap_or_default()
    {
        crate::dsl::model::StackGrowth::Down => {
            quote! { crate::machine::frame::StackGrowth::Down }
        }
        crate::dsl::model::StackGrowth::Up => {
            quote! { crate::machine::frame::StackGrowth::Up }
        }
    };
    let delay_slot_lit = model.machine_frame().map(|f| f.delay_slot).unwrap_or(0);
    let bundle_slots_lit = model.encoding.bundle_slots.unwrap_or(1);

    Ok(quote! {
        #transfer_helpers
        pub struct FrameLowering;

        impl crate::machine::frame::TargetFrameLowering for FrameLowering {
            type Inst = Inst;
            #saved_alignment
            #fixed_registers

            fn spill_layout(&self, class: forge_ir::RegClass) -> Result<Option<crate::machine::frame::SpillLayout>, crate::IrError> {
                __spill_layout(class)
            }

            fn needs_epilogue_label(&self) -> bool { #needs_epilogue_label }

            fn function_alignment(&self) -> u32 { #function_align }

            fn stack_growth(&self) -> crate::machine::frame::StackGrowth { #stack_growth_tok }

            fn delay_slot(&self) -> u8 { #delay_slot_lit }

            fn bundle_slots(&self) -> u32 { #bundle_slots_lit }

            fn loop_alignment(&self) -> u32 { #loop_align }

            fn text_align_fill(&self) -> &'static [u8] {
                &[#(#align_fill_lits),*]
            }

            fn text_align_budget(&self) -> u32 { #align_budget }

            fn emit_epilogue_jump(
                &self,
                encoder: &std::sync::Arc<dyn crate::machine::encoder::TargetEncoder<Inst = Self::Inst>>,
                reg_map: &crate::AllocResult,
                epilogue_block: crate::emit::LabelRef,
                sink: &mut crate::CodeSink,
            ) -> Result<(), crate::IrError> {
                sink.transaction(|sink| { #epilogue_jump_body })
            }

            fn emit_prologue(
                &self,
                frame_size: u32,
                reg_map: &crate::AllocResult,
                sink: &mut crate::CodeSink,
            ) -> Result<(), crate::IrError> {
                let __frame_size = frame_size;
                let __rm = reg_map;
                sink.transaction(|__sink| {
                    #prologue_toks
                    Ok(())
                })
            }

            fn emit_epilogue(
                &self,
                frame_size: u32,
                reg_map: &crate::AllocResult,
                sink: &mut crate::CodeSink,
            ) -> Result<(), crate::IrError> {
                let __frame_size = frame_size;
                let __rm = reg_map;
                sink.transaction(|__sink| {
                    #epilogue_toks
                    Ok(())
                })
            }

            fn emit_spill_load(
                &self,
                reg: forge_ir::PReg,
                address: crate::machine::frame::FrameAddress,
                width: u16,
                sink: &mut crate::CodeSink,
            ) -> Result<(), crate::IrError> {
                // spill_layout 已把所选搬运的容量和对齐交给分配器，不再按主整数类猜槽宽。
                __frame_emit(reg, width, u16::MAX, address, false, true, sink).map(|_| ())
            }

            fn emit_spill_store(
                &self,
                reg: forge_ir::PReg,
                address: crate::machine::frame::FrameAddress,
                width: u16,
                sink: &mut crate::CodeSink,
            ) -> Result<(), crate::IrError> {
                __frame_emit(reg, width, u16::MAX, address, false, false, sink).map(|_| ())
            }
        }
    })
}

/// 按指令名查找 InstInfo（emit/spill 模板用）。
fn inst_info_by_name<'a>(infos: &'a [InstInfo<'a>], name: &str) -> Option<&'a InstInfo<'a>> {
    infos.iter().find(|i| i.inst.name == name)
}

// ───────────────────── 序/尾声的规范序列（v20 A4）─────────────────────

/// **序言 / 尾声**：由生成器按**机器事实 + 角色**生成——谱里只有裸指令。
///
/// v20 A4 删掉了 `[emit.prologue|epilogue]` 与四个伪指令（`@push_callee`/`@pop_callee`/
/// `@frame_alloc`/`@frame_free`）：**函数调用平衡**（保存谁、帧多大、怎么建立帧指针）
/// 是**调用约定**的事，由这里统一发射。顺序由被调方保存**机制**决定：
///
/// - **外置机制**（`layout = "fp-outside"`）：序言保存固定列表 →
///   `frame_set(fp←sp)` → 逐槽保存 callee-saved → **收参** → 分配局部帧；
///   push 可承载的槽直接压栈，其余槽先调整 SP 再按声明宽度保存。尾声
///   `frame_set(sp←fp)` → `sp -= callee-saved 区` → 逆序恢复两区 → `ret`。
/// - **帧内机制**：分配帧 → 按固定槽保存 → 建立 FP → 按 ABI 槽保存 → 收参；
///   尾声分别逆序恢复两区，再释放帧。固定槽搬运从 SP 寻址，不依赖正在恢复的 FP。
///
/// 三条不变量（守卫 `tests/call_layout_emission.rs` 钉住）：① **保存早于收参**——否则存
/// 下来的是实参值而不是调用者的寄存器值，尾声恢复会毁掉调用者的寄存器；② 帧内保存槽
/// 只在 `frame_alloc` 之后写；③ 尾声与序言**同源**（同一份列表与偏移公式，逆序恢复）。
///
/// 固定保存列表、槽布局与搬运能力必须一致；缺少必需的模板返回错误，不能跳过保存。
fn gen_frame_sequence(
    infos: &[InstInfo],
    model: &IsaModel,
    is_prologue: bool,
) -> Result<TokenStream, String> {
    let mut pre: Vec<TokenStream> = Vec::new();
    let mut post: Vec<TokenStream> = Vec::new();
    if is_prologue {
        pre.push(cfi::start(model)?);
    }
    pre.push(super::frame_address::plan_guard(model)?);
    pre.push(fixed::guard());
    if let Some(frame) = model.machine_frame() {
        let mut frame_pre: Vec<TokenStream> = Vec::new();
        // 栈探测必须排在最前（在 callee-saved 保存与帧分配之前）。
        if is_prologue && let Some(stmt) = probe::generate(infos, model, frame)? {
            frame_pre.push(stmt);
        }
        if frame.layout == LayoutMode::FpOutside {
            gen_push_mechanism(infos, model, frame, is_prologue, &mut frame_pre, &mut post)?;
        } else {
            gen_store_mechanism(infos, model, frame, is_prologue, &mut frame_pre, &mut post)?;
        }
        if is_prologue {
            pre.push(quote! {
                if !__rm.omit_frame {
                    #(#frame_pre)*
                }
            });
        } else {
            let ret = ret_stmt(infos)?;
            pre.push(quote! {
                if __rm.omit_frame {
                    #ret
                } else {
                    #(#frame_pre)*
                }
            });
        }
    }
    // 收参：序言里**无条件**发射（与 `[machine.frame]` 无关——只声明参数类的谱也收得到参）。
    let recv = if is_prologue {
        receive::generate(infos)?
    } else {
        quote! {}
    };
    // 保存变参不依赖普通参数的寄存器搬移能力，且在其使用 scratch 之前完成。
    let va_save = if is_prologue {
        gen_va_save(infos, model)?
    } else {
        quote! {}
    };
    Ok(quote! { #(#pre)* #va_save #recv #(#post)* })
}

/// 帧分配/释放的立即数：`[machine.frame].alloc_neg` 决定符号（riscv `addi sp, sp, -N`
/// 是加法指令 + 负立即数；x86/arm64 的 `sub` 自带减号语义）。
fn frame_size_imm(frame: &AbiFrame) -> TokenStream {
    if frame.alloc_neg {
        quote! { -(__frame_size as i64) }
    } else {
        quote! { __frame_size as i64 }
    }
}

/// `sp ← sp ± imm`（`frame_alloc` = 减、`frame_free` = 加）。
///
/// `guarded` = 用 `if __frame_size != 0` 包起来（帧分配/释放都是"零帧不发"）；
/// `trail` 只影响字段列表的尾逗号——为了让**生成物与手写模板时代逐字一致**
/// （伪指令发射带尾逗号、模板行发射不带），与机器码无关。
fn sp_adjust_stmt(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
    role: Role,
    imm: &TokenStream,
    guarded: bool,
    trail: bool,
) -> Result<Option<TokenStream>, String> {
    let Ok(inst) = role_name(infos, role) else {
        return Ok(None);
    };
    let sp = format_ident!("{}", frame.sp);
    let vn = pascal_ident(&inst);
    let Some((reg_fids, imm_fids)) = inst_reg_imm_fids(infos, &inst) else {
        return Err(format!("[{inst}] missing operands"));
    };
    if imm_fids.is_empty() {
        return Err(format!("[{inst}] 作为帧调整指令需要一个 imm 槽"));
    }
    // **立即数超范围时按槽的 min/max 分块**（v27 M6-115）：A64 的 `sub sp,sp,#imm12`
    // 只到 4095，排序/格式化这类函数的帧可达几千字节（实测 4752）⇒ 一条写不出来。
    // 分块依据来自槽数据（`[operand.<名>].min/max`），宿主不按 ISA 写死上限；
    // 块间没有访存/调用，SP 的中间值不参与语义，最终落点仍是 frame_size。
    let imm_slot = infos
        .iter()
        .find(|i| i.inst.name == inst)
        .and_then(|i| {
            i.operands
                .iter()
                .find(|(_, fid, _, _)| (*fid).clone() == imm_fids[0].clone())
                .map(|(_, _, slot, _)| slot.name.clone())
        })
        .and_then(|name| model.operand_slots.iter().find(|s| s.name == name).cloned());
    let (lo, hi) = imm_slot
        .as_ref()
        .map(|s| {
            let width = s.width.unwrap_or(64).clamp(1, 62);
            let signed = s.signed.unwrap_or(false);
            let lo = s
                .min
                .unwrap_or(if signed { -(1i64 << (width - 1)) } else { 0 });
            let hi = s.max.unwrap_or(if signed {
                (1i64 << (width - 1)) - 1
            } else {
                (1i64 << width) - 1
            });
            (lo, hi)
        })
        .unwrap_or((i64::MIN / 2, i64::MAX / 2));
    let lo_lit = proc_macro2::Literal::i64_unsuffixed(lo);
    let hi_lit = proc_macro2::Literal::i64_unsuffixed(hi);
    let mut binds: Vec<TokenStream> = reg_fids.iter().map(|f| quote! { #f: Reg::#sp }).collect();
    binds.extend(imm_fids.iter().map(|f| quote! { #f: __sp_chunk }));
    let ctor = if trail {
        quote! { Inst::#vn { #(#binds,)* } }
    } else {
        quote! { Inst::#vn { #(#binds),* } }
    };
    // alloc_neg 描述指令立即数的符号；事件始终使用 SP 实际变化的字节数，
    // 并遵循 `[machine.frame].stack_growth`（向上增长栈 alloc 增加 SP、free 减小 SP）。
    let sign = match frame.stack_growth {
        crate::dsl::model::StackGrowth::Down => {
            if role == Role::FrameAlloc && !frame.alloc_neg {
                -1i64
            } else {
                1i64
            }
        }
        crate::dsl::model::StackGrowth::Up => {
            if (role == Role::FrameFree && !frame.alloc_neg)
                || (role == Role::FrameAlloc && frame.alloc_neg)
            {
                -1i64
            } else {
                1i64
            }
        }
    };
    let cfi_adjust = cfi::event(quote! { AdjustSp(#sign * __sp_chunk) });
    let body = quote! {
        let mut __sp_adj: i64 = #imm;
        let mut __sp_emitted = false;
        while __sp_adj > #hi_lit {
            let __sp_chunk = #hi_lit;
            let __bytes = __encode_for_sink(&#ctor, __sink).map_err(crate::IrError::Emit)?;
            __sink.put_bytes(&__bytes);
            #cfi_adjust
            __sp_adj -= #hi_lit;
            __sp_emitted = true;
        }
        if #lo_lit < 0 {
            while __sp_adj < #lo_lit {
                let __sp_chunk = #lo_lit;
                let __bytes = __encode_for_sink(&#ctor, __sink).map_err(crate::IrError::Emit)?;
                __sink.put_bytes(&__bytes);
                #cfi_adjust
                __sp_adj -= #lo_lit;
                __sp_emitted = true;
            }
        } else if __sp_adj < 0 {
            return Err(crate::IrError::Emit(
                "sp 调整值超出该 ISA 立即数范围（槽 min = 0，分块无法表达负数）".into(),
            ));
        }
        if __sp_adj != 0 || !__sp_emitted {
            let __sp_chunk = __sp_adj;
            let __bytes = __encode_for_sink(&#ctor, __sink).map_err(crate::IrError::Emit)?;
            __sink.put_bytes(&__bytes);
            #cfi_adjust
        }
    };
    Ok(Some(if guarded {
        quote! { if __frame_size != 0 { #body } }
    } else {
        body
    }))
}
/// 找某条指令某个 imm 字段所属槽的 `(min, max)`（缺省按 width/signed 推）。
///
/// 帧相关立即数（frame_set / sp 调整）用它做**分块**：A64 的 imm12 只到 4095，
/// 排序/格式化函数的帧可达几千字节；上限来自槽数据，宿主不写死。
fn imm_range_of(
    model: &IsaModel,
    infos: &[InstInfo],
    inst: &str,
    fid: &proc_macro2::Ident,
) -> (i64, i64) {
    let slot = infos
        .iter()
        .find(|i| i.inst.name == inst)
        .and_then(|i| {
            i.operands
                .iter()
                .find(|(_, f, _, _)| (*f).clone() == *fid)
                .map(|(_, _, s, _)| s.name.clone())
        })
        .and_then(|name| model.operand_slots.iter().find(|s| s.name == name).cloned());
    match slot {
        Some(s) => {
            let width = s.width.unwrap_or(64).clamp(1, 62);
            let signed = s.signed.unwrap_or(false);
            let lo = s
                .min
                .unwrap_or(if signed { -(1i64 << (width - 1)) } else { 0 });
            let hi = s.max.unwrap_or(if signed {
                (1i64 << (width - 1)) - 1
            } else {
                (1i64 << width) - 1
            });
            (lo, hi)
        }
        None => (i64::MIN / 2, i64::MAX / 2),
    }
}

/// `frame_set`：序言 `fp ← sp`（定宽 ISA 同时 `+ frame_size`）/ 尾声 `sp ← fp`。
fn frame_set_stmt(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
    is_prologue: bool,
) -> Result<Option<TokenStream>, String> {
    let Some(fp_name) = frame.fp.clone() else {
        return Ok(None);
    };
    let Ok(inst) = role_name(infos, Role::FrameSet) else {
        return Ok(None);
    };
    let Some((src_fid, _si, dst_fid, _di)) = inst_move_role(infos, &inst) else {
        return Err(format!(
            "[{inst}] 作为 frame_set 需要「一个 in Reg 槽 + 一个 out/inout Reg 槽」"
        ));
    };
    let Some(info) = infos.iter().find(|i| i.inst.name == inst) else {
        return Err(format!("[{inst}] 不在指令表里"));
    };
    let vn = info.vn.clone();
    let sp = format_ident!("{}", frame.sp);
    let fp = format_ident!("{fp_name}");
    let (src_reg, dst_reg) = if is_prologue {
        (sp, fp.clone())
    } else {
        (fp.clone(), sp)
    };
    let mut binds: Vec<TokenStream> = Vec::new();
    let mut imm_fid: Option<proc_macro2::Ident> = None;
    for (_, fid, slot, _) in info.operands.iter() {
        if *fid == src_fid {
            binds.push(quote! { #fid: Reg::#src_reg });
        } else if *fid == dst_fid {
            binds.push(quote! { #fid: Reg::#dst_reg });
        } else if matches!(slot.kind, OperandKind::Imm | OperandKind::Label) {
            imm_fid = Some(fid.clone());
            let imm = if is_prologue {
                quote! { __fs_chunk }
            } else {
                quote! { 0i64 }
            };
            binds.push(quote! { #fid: #imm });
        }
    }
    let Some(fid) = imm_fid else {
        if is_prologue && frame.layout == LayoutMode::FpInside {
            return Err("fp-inside frame_set requires an immediate to recover entry SP".into());
        }
        let event = cfi::event(if is_prologue {
            quote! { SetFp(0) }
        } else {
            quote! { SetSpFromFp }
        });
        return Ok(Some(quote! {
            let __bytes =
                __encode_for_sink(&Inst::#vn { #(#binds),* }, __sink).map_err(crate::IrError::Emit)?;
            __sink.put_bytes(&__bytes);
            #event
        }));
    };
    if !is_prologue {
        let event = cfi::event(quote! { SetSpFromFp });
        return Ok(Some(quote! {
            let __bytes =
                __encode_for_sink(&Inst::#vn { #(#binds),* }, __sink).map_err(crate::IrError::Emit)?;
            __sink.put_bytes(&__bytes);
            #event
        }));
    }
    // 序言带立即数：`hi` 之外分块；第一块 `src = sp`，后续块 `src = fp`（累加）。
    let (_, hi) = imm_range_of(model, infos, &inst, &fid);
    let hi_lit = proc_macro2::Literal::i64_unsuffixed(hi);
    let ctor_first = quote! { Inst::#vn { #(#binds),* } };
    let lits: Vec<TokenStream> = binds.iter().map(|_| quote! {}).collect();
    let _ = lits;
    let mut binds_next: Vec<TokenStream> = Vec::new();
    for (_, f2, slot, _) in info.operands.iter() {
        if *f2 == src_fid || *f2 == dst_fid {
            binds_next.push(quote! { #f2: Reg::#fp });
        } else if matches!(slot.kind, OperandKind::Imm | OperandKind::Label) {
            binds_next.push(quote! { #f2: __fs_chunk });
        }
    }
    let ctor_next = quote! { Inst::#vn { #(#binds_next),* } };
    let distance = match (frame.layout, frame.stack_growth) {
        (LayoutMode::FpInside, crate::dsl::model::StackGrowth::Down) => {
            quote! { i64::from(__frame_size) }
        }
        (LayoutMode::FpInside, crate::dsl::model::StackGrowth::Up) => {
            quote! { -i64::from(__frame_size) }
        }
        (LayoutMode::FpOutside, _) => quote! { 0i64 },
    };
    let event = cfi::event(quote! { SetFp(#distance) });
    Ok(Some(quote! {
        let mut __fs_adj: i64 = #distance;
        let mut __fs_first = true;
        // 零距离也必须复制 SP 到 FP；外置布局不能因使用带立即数的加法而漏建帧。
        while __fs_first || __fs_adj != 0 {
            let __fs_chunk = if __fs_adj > #hi_lit {
                #hi_lit
            } else if __fs_adj < -(#hi_lit) {
                -(#hi_lit)
            } else {
                __fs_adj
            };
            let __bytes = if __fs_first {
                __encode_for_sink(&#ctor_first, __sink)
            } else {
                __encode_for_sink(&#ctor_next, __sink)
            }
            .map_err(|e| crate::IrError::Emit(e))?;
            __sink.put_bytes(&__bytes);
            __fs_adj -= __fs_chunk;
            __fs_first = false;
        }
        // 分块建立 FP 时，中途仍以未变的 SP 展开；完成后才切换 CFA。
        #event
    }))
}
/// 内置保存区：序言和尾声共用完整槽表，恢复仅反转遍历顺序。
/// 每个槽独立按保存宽度、寄存器文件和模板基址发射，不再根据主类分派。
fn callee_saved_loop(
    infos: &[InstInfo],
    model: &IsaModel,
    is_store: bool,
) -> Result<TokenStream, String> {
    let stack_up = model
        .machine_frame()
        .is_some_and(|f| f.stack_growth == crate::dsl::model::StackGrowth::Up);
    let transfer = saved::transfer(infos, model, !is_store)?;
    let iter = if is_store {
        quote! { __rm.saved_registers.slots().iter() }
    } else {
        quote! { __rm.saved_registers.slots().iter().rev() }
    };
    let event = cfi::event(if is_store {
        quote! { Save { reg: __preg, from_fp: true, offset: __disp } }
    } else {
        quote! { Restore(__preg) }
    });
    let (disp_tok, sp_disp_tok) = if stack_up {
        (
            quote! { i64::from(__slot.depth) },
            quote! { i64::from(__frame_size) },
        )
    } else {
        (
            quote! { -i64::from(__slot.depth) },
            quote! { -i64::from(__frame_size) },
        )
    };
    Ok(quote! {
        for __slot in #iter {
            let __preg = __slot.reg;
            let __disp = #disp_tok;
            let __sp_disp = #sp_disp_tok;
            #transfer
            #event
        }
    })
}

/// 尾声的返回指令（角色 `ret`；缺角色**明确报错**——没有返回的函数不是函数）。
fn ret_stmt(infos: &[InstInfo]) -> Result<TokenStream, String> {
    let inst = role_name(infos, Role::Ret)
        .map_err(|e| format!("尾声需要返回指令（roles = [\"ret\"]）：{e}"))?;
    let Some(info) = infos.iter().find(|i| i.inst.name == inst) else {
        return Err(format!("[{inst}] 不在指令表里"));
    };
    if !info.operands.is_empty() {
        return Err(format!("[{inst}] 作为 ret 不应带操作数"));
    }
    let vn = info.vn.clone();
    Ok(quote! {
        let __bytes = __encode_for_sink(&Inst::#vn, __sink).map_err(crate::IrError::Emit)?;
        __sink.put_bytes(&__bytes);
    })
}

/// 外置保存区先独立分配，建立 FP 后再保存 ABI 义务；所有槽都按真实布局发射。
fn gen_push_mechanism(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
    is_prologue: bool,
    pre: &mut Vec<TokenStream>,
    _post: &mut Vec<TokenStream>,
) -> Result<(), String> {
    let fixed = fixed::sequence(
        infos,
        model,
        frame,
        true,
        !is_prologue,
        quote! { &__rm.fixed_saved_registers },
    )?;
    let saved = fixed::sequence(
        infos,
        model,
        frame,
        true,
        !is_prologue,
        quote! { &__rm.saved_registers },
    )?;
    if is_prologue {
        pre.push(fixed);
        if let Some(set) = frame_set_stmt(infos, model, frame, true)? {
            pre.push(set);
        }
        pre.push(saved);
        // 将未保存 callee-saved 差额与局部帧大小合并为单次 `Role::FrameAlloc` 发射，
        // 消除序言中相邻的两条 `sub sp` 指令；差额 > 0 且无 `frame_alloc` 时仍 fail-closed。
        let total_imm = if frame.alloc_neg {
            quote! { -__total_alloc }
        } else {
            quote! { __total_alloc }
        };
        if let Some(alloc) = sp_adjust_stmt(
            infos,
            model,
            frame,
            Role::FrameAlloc,
            &total_imm,
            false,
            true,
        )? {
            pre.push(quote! {
                let __gap = (__rm.callee_saved_bytes - i64::from(__rm.saved_registers.bytes())).max(0);
                let __total_alloc = __gap + i64::from(__frame_size);
                if __total_alloc > 0 {
                    #alloc
                }
            });
        } else {
            pre.push(quote! {
                if __rm.callee_saved_bytes > i64::from(__rm.saved_registers.bytes()) {
                    return Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING",
                        "saved-register gap needs a frame_alloc instruction"));
                }
            });
        }
    } else {
        if let Some(set) = frame_set_stmt(infos, model, frame, false)? {
            pre.push(set);
            let bytes = if frame.alloc_neg {
                quote! { -i64::from(__rm.saved_registers.bytes()) }
            } else {
                quote! { i64::from(__rm.saved_registers.bytes()) }
            };
            if let Some(alloc) =
                sp_adjust_stmt(infos, model, frame, Role::FrameAlloc, &bytes, false, false)?
            {
                // 保存集为空时 `sp_adjust_stmt` 仍会发一条 imm=0 的调整（它把
                // "没发过任何指令" 当作需要发一条 0）；S2.3 的过滤会把保存集
                // 缩到空，这里显式跳过。
                pre.push(quote! {
                    if __rm.saved_registers.bytes() > 0 {
                        #alloc
                    }
                });
            }
        } else if let Some(free) = sp_adjust_stmt(
            infos,
            model,
            frame,
            Role::FrameFree,
            &quote! { __total_free },
            false,
            true,
        )? {
            pre.push(quote! {
                let __gap = (__rm.callee_saved_bytes - i64::from(__rm.saved_registers.bytes())).max(0);
                let __total_free = __gap + i64::from(__frame_size);
                if __total_free > 0 {
                    #free
                }
            });
        }
        pre.push(saved);
        pre.push(fixed);
        pre.push(ret_stmt(infos)?);
    }
    Ok(())
}

/// 内置保存区位于分配帧内。FP 建立前与恢复时统一从当前 SP 寻址，
/// 寄存器值、编码视图、槽大小和对齐来自同一物理搬运表。
fn gen_store_mechanism(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
    is_prologue: bool,
    pre: &mut Vec<TokenStream>,
    _post: &mut Vec<TokenStream>,
) -> Result<(), String> {
    let fixed = fixed::sequence(
        infos,
        model,
        frame,
        false,
        !is_prologue,
        quote! { &__rm.fixed_saved_registers },
    )?;
    if is_prologue {
        if let Some(alloc) = sp_adjust_stmt(
            infos,
            model,
            frame,
            Role::FrameAlloc,
            &frame_size_imm(frame),
            true,
            true,
        )? {
            pre.push(alloc);
        }
        pre.push(fixed);
        if let Some(set) = frame_set_stmt(infos, model, frame, true)? {
            pre.push(set);
        }
        pre.push(callee_saved_loop(infos, model, true)?);
    } else {
        pre.push(callee_saved_loop(infos, model, false)?);
        pre.push(fixed);
        if let Some(free) = sp_adjust_stmt(
            infos,
            model,
            frame,
            Role::FrameFree,
            &quote! { i64::from(__frame_size) },
            true,
            true,
        )? {
            pre.push(free);
        }
        pre.push(ret_stmt(infos)?);
    }
    Ok(())
}

/// 变参保存区复用显式 spill 模板，但只接受精确槽宽。标量 spill 可以把窄值
/// 放入较宽私有槽；ABI 保存区不允许这种覆盖，因为相邻槽属于另一个参数。
/// 不从指针宽度或寄存器池默认视图推导宽度：SysV 的 XMM 槽是 16 字节，
/// 非 64 位目标也可以有独立的地址宽度、GPR 宽度和向量宽度。
fn gen_va_save(_infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
    let sp_expr = if model
        .machine_frame()
        .is_some_and(|f| f.stack_growth == crate::dsl::model::StackGrowth::Up)
    {
        quote! { __disp - i64::from(__frame_size) - i64::from(__rm.callee_saved_bytes) }
    } else {
        quote! { __disp + i64::from(__frame_size) + i64::from(__rm.callee_saved_bytes) }
    };
    Ok(quote! {
        if let Some(__base_off) = __rm.va_save_off
            && let Some(__save) = __rm.call_layout.as_ref()
                .and_then(|cl| cl.va_area.as_ref())
                .and_then(|va| va.save.as_ref())
        {
            let __plan = __rm.call_layout.as_ref().expect("va save requires a call plan");
            let __base = <ABI as crate::machine::abi::TargetABI>::frame_layout(&ABI)
                .frame_base(__plan.stack.align, __rm.fixed_saved_registers.depth())?;
            // 固定 ABI 区不能挪动槽来满足指令要求。区域对齐与每个实际模板的
            // 对齐分别检查；选择宽度、编码视图和对齐仍来自同一次模板查询。
            __base.require_alignment(__base_off, __save.align)?;
            for __slot in &__save.slots {
                let __disp = __base_off.checked_add(i64::from(__slot.offset))
                    .ok_or_else(|| crate::IrError::Semantic("va save address overflow".into()))?;
                let __preg = forge_ir::PReg::new(__slot.reg.slot, __slot.reg.class);
                let __width = u16::try_from(__slot.size).map_err(|_| crate::IrError::capability(
                    "SPEC_FRAME_OP_MISSING", "va save slot width exceeds representation"))?;
                let __layout = __frame_layout(__preg, __width, __width, false)?;
                __base.require_alignment(__disp, __layout.align)?;
                let __address = crate::machine::frame::FrameAddress {
                    fp: Some(__disp),
                    sp: Some(#sp_expr),
                };
                __frame_emit(__preg, __width, __width, __address, false, false, __sink)?;
            }
        }
    })
}
