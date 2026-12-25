//! TargetLowering 生成：Opcode → 指令序列（谓词/占位符/临时寄存器）。
//!
//! 从 `integration.rs` 拆分（原 2060-3524 行）。依赖 integration 的工具
//! 函数（fids/inst_fids/inst_move_role/parse_i64_lit/compile_pred_guard/
//! gen_lowering_attrs/strip_placeholder_decls/lowering_token_kind/
//! parse_mem_template/collect_phys_clobbers/inst_reg_imm_fids）与
//! codegen 的 pascal_ident、model 类型。
//!
//! 调用与返回按 ABI 落点、值寄存器类及传输宽度查询 MoveTable。
//! 栈实参在 IR 合法化阶段通过 Store/Fstore 物化，本模块只搬运剩余寄存器实参；
//! 缺少物化的栈落点直接报错，不以整数指令或地址宽度代替浮点/对象访问。
//!
//! 间接对象及结果缓冲也在 IR 中物化。这里不再分配临时槽或恢复隐藏指针后另做访存；
//! 对象大小、对齐和指针类型只由目标布局与 ABI 计划决定，与浮点搬运表无关。

use super::super::match_tree::{self, MatchNode};
use super::super::model::*;
use super::super::pred::{self, CmpOp, Pred};
use super::integration::{
    collect_phys_clobbers, gen_lowering_attrs, inst_exists, inst_fids, lowering_token_kind,
    parse_i64_lit, parse_mem_template_vreg, strip_placeholder_decls,
};
use super::{InstInfo, field_ctor_expr};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

// ─────────────────────── TargetLowering ───────────────────────

/// 裁决顺序由调用方给出。第一个无条件候选截断后续分支；否则保留调用方的缺失诊断。
/// 每个条件只在先前条件失败时求值。兄弟规则平铺，生成 Rust 的语法深度不依赖规则数量。
fn ordered_choice(
    choices: impl IntoIterator<Item = (Option<TokenStream>, TokenStream)>,
    mut fallback: TokenStream,
) -> TokenStream {
    let mut arms = TokenStream::new();
    for (guard, body) in choices {
        match guard {
            Some(guard) => arms.extend(quote! { () if #guard => { #body }, }),
            None => {
                fallback = body;
                break;
            }
        }
    }
    if arms.is_empty() {
        return quote! { { #fallback } };
    }
    quote! { match () { #arms _ => { #fallback } } }
}

/// lowering 的分段产物（S1.2）：`main` 是共享结构（属性源、`select_rule` 分派、
/// `TargetLowering` impl、终结符与树型匹配），`fragments` 是每条 op 的
/// `impl Lowering { __select_<op> / __lower_<op> }`。落盘时前者留在主文件、
/// 后者按 op 族写进独立片段并用 `include!` 拼回同一模块。
pub(crate) struct LoweringParts {
    pub main: TokenStream,
    pub fragments: Vec<(String, TokenStream)>,
}

/// 分段入口（S1.2）：主件 + 每条 op 一个可独立 `include!` 的片段。
/// 由 `integration::gen_integration_parts()` 调用。
pub(crate) fn gen_lowering_parts(
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<LoweringParts, String> {
    // 引用名 → 候选指令：每条指令登记自己的 `name`，并（若有）登记它的 `ref`。
    // **多条指令共用一个 `ref`** 就是多态引用（原先 `别名清单（更早的机制）` 的语义）。
    // 同引用名多形状（如 add reg,reg 与 add reg,imm）→ 由 gen_lowering_insts
    // 按模板操作数 token 类型消歧（reg/imm/mem/cond）。
    let name_to_vn = instruction_references(infos);
    // 占位符表（v28 M1）：谱内数据 + 内置旧名；下面所有模板生成共用这一份。
    let ph = super::placeholder::PlaceholderTable::from_model(model)?;

    // 每条 op 的 lowering 进独立片段；主件只保留分派。
    let mut lower_dispatch: Vec<TokenStream> = Vec::new();
    let mut select_dispatch: Vec<TokenStream> = Vec::new();
    let mut fragments: Vec<(String, TokenStream)> = Vec::new();
    // 谓词属性源（v18 S8b-1 / S8d）：`__AC` 缓存 + 每属性一个助手，**与 op 无关**，
    // 只发射一次、放在 `match op` 之前。历史实现把它塞进每个 op 臂（x86 100 份
    // 相同文本 = 243 KB 生成物的纯重复）；S8d 起属性**按需**算（旧实现每次
    // `lower_inst` 都把 9 个属性全算一遍），且谓词名在生成期就解析成具体助手调用
    // （不再有 `match name { "rd" => … }` 字符串分派）。
    let lowering_attrs = gen_lowering_attrs()?;
    // 调用指令序列也走普通模板裁决；动态 ABI 搬运只包装选中的序列。
    // 目标可声明一条或多条指令，不再由唯一 call 角色限制可重定位调用的范围。
    // **变参的 `VaStart`/`VaArg` 不在这里**（v20 V6）：它们由管线按约定数据展开成显式 IR
    // （`forge-codegen/src/pipeline/va_expand.rs`）——落点/游标/推进全在 plan 的
    // `va.fields`/`va.arg_rules` 里，生成器不需要知道"这是哪份约定"，谱也不必为变参申报能力。
    // 生成物里因此**没有**这两个 op 的臂：管线没展开就会走到 "no matching rule"。
    // 按 op 分组，组内按裁决序（priority 降 / 谓词叶子数降 / 声明序升）——
    // 见 `IsaModel::lowering_by_op`，与 validate 的死规则判定同读一份顺序。
    let by_op = model.lowering_by_op();
    // 操作数符号预绑定（**保持历史语义**）：整个 `lower_inst` 调用按全谱最大
    // `{N}` 计算一次 `rd/rd2/rs1..rsN`，再作为参数交给每条 op 的片段。这样
    // 即使某条 op 用不到这些绑定，`ctx.alloc_xreg` 的调用次数/顺序也与拆分前
    // 完全一致——虚拟寄存器编号不因分段而漂移。
    let max_op_idx: usize = model
        .lowering
        .iter()
        .flat_map(|r| &r.insts)
        .flat_map(|t| {
            t.split(['{', '}'])
                .skip(1)
                .step_by(2)
                .filter_map(|tok| tok.parse::<usize>().ok())
        })
        .max()
        .unwrap_or(0);
    let op_binds: TokenStream = (0..=max_op_idx)
        .map(|i| {
            let rsn = format_ident!("rs{}", i + 1);
            quote! {
                let #rsn = args.get(#i).copied().unwrap_or_else(|| ctx.alloc_xreg(__DEFAULT_GPR_CLASS));
            }
        })
        .collect();
    let bind_params: Vec<syn::Ident> = (0..=max_op_idx)
        .map(|i| format_ident!("rs{}", i + 1))
        .collect();
    for (op_name, rules) in by_op {
        let op_ident = format_ident!("{op_name}");
        // 每条 op 的兜底也带上属性快照（v27 M6-108：只有 op 名不够，Iadd 这类
        // 按宽度分派的族要看到 rd/rs1_width 才能判断是哪一档没规则）。
        let mut dt_rules: Vec<super::lowering_dt::DtRule> = Vec::new();
        let mut rule_bodies = Vec::new();
        for (rule_index, rule) in rules.iter().enumerate() {
            // 展开 insts 模板 → 指令构造序列（符号化操作数 {out}/{0}/{1}）
            let resolved =
                resolve_lowering_insts(&rule.insts, &name_to_vn, lowering_width_hint(rule), &ph)?;
            validate_call_templates(rule, &resolved)?;
            validate_fixed_templates(rule, &resolved, model)?;
            let features = TemplateFeatures::from_resolved(&resolved);
            let feature_guard = features.guard();
            let feature_guard = if features.0.is_empty() {
                feature_guard
            } else {
                let requirements =
                    format!("; unavailable target feature candidates: {:?}", features.0);
                quote! { {
                    let available = #feature_guard;
                    if !available { __feature_error = #requirements; }
                    available
                } }
            };
            let inst_toks = gen_resolved_lowering(&resolved, infos, &ph, model)?;
            // 模板临时寄存器预声明：从占位符注册表收集（{g}/{gN} → GPR、
            // {f}/{fN} → FPR）。新增临时占位符只改 placeholder.rs。
            let mut t_binds: Vec<TokenStream> = Vec::new();
            let mut tf_binds: Vec<TokenStream> = Vec::new();
            // v21 W6：声明了 `temps` ⇒ 用显式集合（并校验无未声明临时）；否则沿用旧扫描。
            let rule_temps = match rule.temps.as_ref() {
                Some(decl) => super::placeholder::explicit_temps(&ph, decl, &rule.insts)?,
                None => super::placeholder::collect_temps(&ph, &rule.insts),
            };
            for (var, cls) in rule_temps {
                let vid = format_ident!("{var}");
                match cls {
                    super::placeholder::PhTemp::Gpr => {
                        t_binds.push(quote! { let #vid = ctx.alloc_xreg(__DEFAULT_GPR_CLASS); });
                    }
                    super::placeholder::PhTemp::Fpr => {
                        tf_binds.push(quote! { let #vid = ctx.alloc_xreg(__DEFAULT_FPR_CLASS); });
                    }
                }
            }
            let t_bind: TokenStream = if t_binds.is_empty() {
                quote! {}
            } else {
                quote! { #(#t_binds)* }
            };
            let tf_bind: TokenStream = if tf_binds.is_empty() {
                quote! {}
            } else {
                quote! { #(#tf_binds)* }
            };
            // clobber：模板中写死的物理寄存器（RAX/RDX 等）——regalloc 本点避开
            let clobbers = collect_phys_clobbers(&rule.insts, infos, model)?;
            let is_call = matches!(op_name, "Call" | "CallIndirect");
            let clobber_set: TokenStream = if clobbers.is_empty() {
                quote! {}
            } else if is_call {
                // 模板物理写与被调方 ABI 破坏集合并，不能覆盖任何寄存器类的保存义务。
                quote! { ctx.current_clobbers.extend([#(#clobbers),*]); }
            } else {
                quote! { ctx.current_clobbers = vec![#(#clobbers),*]; }
            };
            // `{cc}` 占位符：__cc = 当前 IR 条件 → 本 ISA 编码。**只有真的用 `{cc}`
            // 的规则才发射绑定**（`{cc}` 在 `placeholder.rs` 里唯一映射到 `__cc`，
            // 见那里的 `ctor: |_| quote!{ __cc }`）——不用 `{cc}` 的规则连
            // `let __cc: u8 = 0;` 都不该有，那是永远读不到的代码。
            // 条件已归一到 immediate 通道（v3 S1）：宿主把 `Immediate::IntCC`
            // 折成 `IntCC::code()`（1..=10）放进 `current_immediates[0]`；这里用
            // **宿主函数**把它折成 IR 条件的规范名（`"eq"`…`"uge"`），再查 ISA 的
            // `[conventions.cond]`（按 `ir` 字段）得到**本 ISA 的编码**——生成代码里
            // 不出现 `IntCC`，映射完全是数据（v18 S3b；此前是硬编码的 x86 setcc 表）。
            let uses_cc = rule.insts.iter().any(|s| s.contains("{cc}"));
            let uses_cc_inv = rule.insts.iter().any(|s| s.contains("{cc_inv}"));
            let cc_bind: TokenStream = if uses_cc || uses_cc_inv {
                let arms: Vec<TokenStream> = model
                    .cond_ir_codes()
                    .into_iter()
                    .map(|(name, _code)| {
                        let lit = syn::LitStr::new(name, proc_macro2::Span::call_site());
                        // v21 W6+：字段是 **IR 条件枚举**（`IntCC`）——条件名就是助记符，
                        // 变体名 = PascalCase（`sle` → `Sle`）；机器码只在编码边界折。
                        let vi = crate::dsl::codegen::pascal_ident(name);
                        quote! { Some(#lit) => forge_ir::IntCC::#vi, }
                    })
                    .collect();
                // v21 W6：`{cc_inv}` 用**逆条件**反查同一张表（`ir_inverse_cond` 给逆名，
                // 编码仍是谱的数据）。只在规则真的用到时才发射那一条绑定。
                let cc_ir = model.cond_ir_codes();
                let inv_arms: Vec<TokenStream> = if uses_cc_inv {
                    cc_ir
                        .iter()
                        .filter_map(|(name, _)| {
                            let inv = crate::dsl::model::ir_inverse_cond(name)?;
                            let lit = syn::LitStr::new(name, proc_macro2::Span::call_site());
                            let vi = crate::dsl::codegen::pascal_ident(inv);
                            Some(quote! { Some(#lit) => forge_ir::IntCC::#vi, })
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let cc_plain: TokenStream = if uses_cc {
                    quote! {
                        let __cc: forge_ir::IntCC = match crate::prelude::intcc_name(
                            ctx.current_immediates.first().copied().unwrap_or(0) as u8,
                        ) {
                            #(#arms)*
                            // 未知码 = 坏 IR（Verifier 的 MissingCondImmediate 会先报）；
                            // 本 ISA 未映射的条件已在**编译期**拒绝（validate 层），
                            // 故这里不猜条件，直接 fail-closed。
                            _ => {
                                return Err(crate::prelude::IrError::Internal(
                                    "未知的 IR 整数条件码".into(),
                                ));
                            }
                        };
                    }
                } else {
                    quote! {}
                };
                let cc_inverted: TokenStream = if uses_cc_inv {
                    quote! {
                        let __cc_inv: forge_ir::IntCC = match crate::prelude::intcc_name(
                            ctx.current_immediates.first().copied().unwrap_or(0) as u8,
                        ) {
                            #(#inv_arms)*
                            _ => {
                                return Err(crate::prelude::IrError::Internal(
                                    "未知的 IR 整数条件码".into(),
                                ));
                            }
                        };
                    }
                } else {
                    quote! {}
                };
                quote! {
                    #cc_plain
                    #cc_inverted
                }
            } else {
                // 不用 `{cc}` ⇒ 没有任何 token 引用 `__cc` ⇒ 不发射（此前的
                // `let __cc: u8 = 0;` 是死代码，x86 上约占 900 处）。
                quote! {}
            };
            let fixed_sequence = super::fixed_sequence::lower(rule, model)?;
            let sequence_start = rule.fixed_sequence.as_ref().map(|_| {
                quote! {
                    let __sequence_start = __pack.insts.len();
                }
            });
            let mut body = quote! {
                #cc_bind
                #t_bind
                #tf_bind
                #clobber_set
                #sequence_start
                #(#inst_toks)*
                #fixed_sequence
            };
            if is_call {
                body = gen_call_lowering(op_name, body);
            }
            let body = quote! { #body Ok(__pack) };
            rule_bodies.push(quote! { #rule_index => { #body } });
            // 类型谓词与候选指令扩展只生成一次，经 ISLE 风格决策树编译器合并公共属性分派。
            let parsed_pred = match &rule.when {
                Some(v) => Some(
                    pred::parse(v)
                        .map_err(|e| format!("[[lower.{}]] when: {e}", rule.op.as_str()))?,
                ),
                None => None,
            };
            let fg = (!features.0.is_empty()).then_some(feature_guard);
            dt_rules.push(super::lowering_dt::DtRule::new(parsed_pred, fg, rule_index));
        }
        let select = super::lowering_dt::compile_decision_tree(
            &dt_rules,
            model,
            quote! { Err(__feature_error) },
        );
        let select_fn = format_ident!("__select_{op_name}");
        let lower_fn = format_ident!("__lower_{op_name}");
        fragments.push((
            format!("lowering_{op_name}"),
            quote! {
                impl Lowering {
                    fn #select_fn(
                        __ac: &mut __AC<'_>,
                        ctx: &crate::prelude::LowerCtx,
                    ) -> Result<usize, &'static str> {
                        let mut __feature_error = "";
                        #select
                    }

                    fn #lower_fn(
                        __ac: &mut __AC<'_>,
                        args: &[crate::prelude::XReg],
                        results: &[crate::prelude::XReg],
                        ctx: &mut crate::prelude::LowerCtx,
                        rd: crate::prelude::XReg,
                        rd2: crate::prelude::XReg,
                        #(#bind_params: crate::prelude::XReg,)*
                    ) -> Result<crate::prelude::InstPacket<Inst>, crate::prelude::IrError> {
                        let mut __pack = crate::prelude::InstPacket::new();
                        match Self::#select_fn(__ac, ctx) {
                            Ok(rule) => match rule {
                                #(#rule_bodies,)*
                                _ => unreachable!("lowering rule identity"),
                            },
                            Err(__feature_error) => {
                                Err(Self::__missing_rule(__ac, ctx, #op_name, __feature_error))
                            }
                        }
                    }
                }
            },
        ));
        select_dispatch.push(quote! {
            crate::prelude::Opcode::#op_ident { .. } => Self::#select_fn(__ac, ctx),
        });
        lower_dispatch.push(quote! {
            crate::prelude::Opcode::#op_ident { .. } => Self::#lower_fn(
                &mut __ac, args, results, ctx, rd, rd2, #(#bind_params),*
            ),
        });
    }

    // terminator 指令引用：**按语义角色查表**（`roles = ["ret"|"jump"|
    // "branch"|"test"]`）。v14 是按 `[abi].*_inst` 名指针 + 按 ISA 形态猜的
    // 默认名（变长 → JMP_REL32、定宽 → JAL），x86 靠默认"恰好能跑"；
    // 角色化后缺声明就是缺声明，对应终结符明确降级为 Unsupported。
    let ret_inst = role_name(infos, Role::Ret).unwrap_or_default();
    let jump_inst = role_name(infos, Role::Jump).unwrap_or_default();
    let branch_inst = role_name(infos, Role::Branch).unwrap_or_default();
    let test_inst = role_name(infos, Role::Test).unwrap_or_default();
    // 指令存在性：终结符指令必须声明（缺失 → 该终结符 Unsupported，
    // 生成代码引用不存在的变体是编译错误；用查找失败兜底报错信息）。
    // 存在性 = `inst_exists`（与操作数无关——RET/NOP 无操作数，不能
    // 用 `inst_fids` 空 vec 判断）。
    let has_ret = inst_exists(infos, &ret_inst);
    let has_jmp = inst_exists(infos, &jump_inst);
    let has_jcc = inst_exists(infos, &branch_inst);
    let _has_test = inst_exists(infos, &test_inst);
    // v21 W6：**终结序列已谱面化** ⇒ 有角色却没声明 `[lower.Jmp]`/`[lower.Br]` 就是谱的缺陷，
    // 生成期直接报错（不再静默走"按字段个数猜 ISA"的旧路径）。
    let declares = |op: &str| {
        model
            .lower_terms
            .as_ref()
            .is_some_and(|m| m.contains_key(op))
    };
    if has_jmp && !declares("Jmp") {
        return Err(format!(
            "谱声明了 `roles = [\"jump\"]` 的指令 `{jump_inst}`，但缺 `[lower.Jmp]` \
             （v21 W6：终结序列已谱面化，见 docs/reference/isa-dsl.md）"
        ));
    }
    if has_jcc && !declares("Br") {
        return Err(format!(
            "谱声明了 `roles = [\"branch\"]` 的指令 `{branch_inst}`，但缺 `[lower.Br]` \
             （v21 W6：终结序列已谱面化，见 docs/reference/isa-dsl.md）"
        ));
    }
    // 分支 lowering 使用 `[lower.Br]`/`[lower.Jmp]`，返回使用 ABI 搬运能力，因此
    // 这里原先那批"按字段个数猜 ISA 形态"的探测（`_has_jal`、`_jal_dest/_jal_target`、
    // `_b_src/_b_src2/_b_target`）**全部删除**：它们自 W6-a 起就没有消费者，
    // 留着只会让人以为还在按形状猜。跳转/分支的落点由终结序列与指令自己的槽结构决定。
    // 类型化字段名（按指令名查，缺省 op0/op1/op2 兜底——集成层构造用）
    let fids =
        |name: &str| -> Vec<syn::Ident> { inst_fids(infos, name).into_iter().cloned().collect() };
    let jmp_f = fids(&jump_inst);
    let _jmp_rel = jmp_f
        .first()
        .cloned()
        .unwrap_or_else(|| format_ident!("target"));
    let test_f = fids(&test_inst);
    let (_t_a, _t_b) = if test_f.len() == 2 {
        (test_f[0].clone(), test_f[1].clone())
    } else {
        (format_ident!("src"), format_ident!("src2"))
    };
    let jcc_f = fids(&branch_inst);
    let (_jcc_cond, _jcc_rel) = if jcc_f.len() == 2 {
        (jcc_f[0].clone(), jcc_f[1].clone())
    } else {
        (format_ident!("cond"), format_ident!("target"))
    };
    // sret 地址是普通 XReg，读取它会把活区间延长到 Return；内部调用的破坏集
    // 因此能触发正常保存/恢复。物理目标只来自计划，不能按 ISA 名猜 RAX 或 RCX。
    let sret_move = {
        // 指针可以位于任意声明的寄存器文件；传输位数读取该值的目标指针类型，
        // 不能用地址寄存器容量或默认物理视图代替。
        let transfer =
            super::abi_moves::transfer(quote! { __value }, quote! { __target.preg() }, true);
        quote! {
            let __value = ctx.sret_value.ok_or_else(|| crate::prelude::IrError::Internal(
                "sret 返回缺少入口捕获的结果缓冲地址".into(),
            ))?;
            #transfer
            ctx.current_clobbers.push(forge_ir::RegClobber::all(__target.slot, __target.class));
        }
    };
    let sret_echo = quote! {
        if let Some(__target) = ctx.conv.layout().and_then(|p| p.hidden.sret_echo.clone()) {
            #sret_move
        }
    };
    // 返回只交付已物化的 ABI 值。单值、多值和隐藏地址共用物理搬运能力，
    // 其候选约束按源分配池、目标物理视图、对象字节数和已启用扩展选择指令。
    // 恢复寄存器及实际返回指令仍属于尾声，不另设按类型类别分派的返回模板。
    let return_body: TokenStream = {
        let transfer = super::abi_moves::transfer(quote! { __value }, quote! { __target }, true);
        quote! {
            // 间接结果必须先成为 Store + void Return，不能以空返回掩盖未完成的物化。
            if ctx.conv.layout().is_some_and(|p| matches!(p.ret, crate::machine::abi_model::RetLoc::Indirect { .. })) {
                return Err(crate::IrError::Unsupported("indirect return must be materialized before lowering".into()));
            }
            // 已物化的寄存器返回必须一一对应，不能丢弃多余分量或把空 Return 当成功。
            let __targets: Vec<forge_ir::PReg> = ctx.conv.layout()
                .map(|p| p.ret.reg_refs().map(|r| r.preg()).collect()).unwrap_or_default();
            if __targets.len() != values.len() {
                return Err(crate::IrError::Unsupported(format!(
                    "return values ({}) do not match ABI registers ({})", values.len(), __targets.len())));
            }
            // 返回目标的固定物理寄存器不在虚拟绑定表里：多个返回值逐项搬运时，
            // 前一项写入的目标寄存器可能正是后一项源值所在的寄存器（并行拷贝
            // 冲突），分配器看不见该物理写入就会静默覆盖后续源值。把全部返回
            // 目标登记进本终结符指令的破坏集，让分配器在返回序列上避开/溢出
            // 被占用的目标寄存器，保证并行拷贝语义。
            for &__target in &__targets {
                ctx.current_clobbers.push(forge_ir::RegClobber::All(__target));
            }
            // void 没有可搬移的语言层结果，不能分配一个无定义的临时值冒充它。
            // 显式 sret 虽然为 void，仍须履行计划中的地址回送义务。
            if values.is_empty() {
                #sret_echo
                return Ok(__pack);
            }
            for (__operand, __target) in values.iter().zip(__targets) {
                let __value = value_to_xreg.get(*__operand).copied()
                    .ok_or_else(|| crate::prelude::IrError::Internal(
                        "return operand has no shared virtual register".into()
                    ))?;
                #transfer
            }
            #sret_echo
            Ok(__pack)
        }
    };
    // Jump：跳转指令（roles = ["jump"]）。定宽 jump 按字段形状分派：
    //   ≥2 字段（riscv JAL：[dest gpr out, target label]）→ `jal x0, target`；
    //   单 label 槽（arm64 B：imm26，无 dest 寄存器）→ `b target`（bare）。
    //   变长（x86 JMP_REL32 语义）→ label 槽 = 尾部 imm（REL4 fixup）。
    // 变体名按键派生，避免硬编码 Inst::JmpRel32/Inst::Jal/Inst::B。
    let _jump_vn = crate::dsl::codegen::pascal_ident(&jump_inst);
    // 终结序列候选：`when` 编译为 `PatPred` 静态量，按 priority/叶子数/声明序裁决。
    let mut term_statics: Vec<TokenStream> = Vec::new();
    let br_seqs = gen_term_seqs("Br", model, infos, &name_to_vn, &ph, &mut term_statics)?;
    let brcmp_seqs = gen_term_seqs("BrCmp", model, infos, &name_to_vn, &ph, &mut term_statics)?;
    // v21 W6：谱声明了 `[lower.Jmp]` 就用**谱面序列**（未声明则走下面的旧路径）。
    // `Jmp` 无分支条件，校验拒绝 `when`，取第一条即可。
    let spec_jump_body: Option<TokenStream> = match model
        .lower_terms
        .as_ref()
        .and_then(|m| m.get("Jmp"))
        .and_then(|v| v.first())
    {
        Some(tl) => Some({
            let seq = gen_lowering_insts(&tl.insts, infos, &name_to_vn, None, &ph, model)?;
            quote! {
                let __target_block = target.index() as i64;
                #(#seq)*
                Ok(__pack)
            }
        }),
        None => None,
    };
    let jump_body: TokenStream = if let Some(b) = spec_jump_body {
        b
    } else {
        quote! {
            let _ = __pack;
            Err(crate::prelude::IrError::capability("SPEC_TERMINATOR_MISSING",
                "ISA-DSL jump lowering: 谱缺 `[lower.Jmp]`（v21 W6：终结序列唯一来源 = 谱面）",
            ))
        }
    };
    // Branch：终结符条件分派按 ISA 声明形状：
    //   x86   = test cond,cond → je false → jmp true（v11 语义；TEST/JCC/JMP
    //           三角色齐全）
    //   riscv = beq cond, X0, false → jal x0, true（BEQ 3 字段 + JAL 定宽）
    //   arm64 = cbz cond, false → b true（branch 指令 [reg, label] 两字段 +
    //           bare 定宽 jump：cond 寄存器 == 0 → else，否则落 b true）
    let _test_vn = crate::dsl::codegen::pascal_ident(&test_inst);
    let _branch_vn = crate::dsl::codegen::pascal_ident(&branch_inst);
    let _beq_vn = crate::dsl::codegen::pascal_ident(&branch_inst);
    // v21 W6：`test`+`jcc` 这一对里，"条件不成立就跳 false"原来**硬编码 `4u8`**
    // （= x86 的 `je`）。现在从 `[enum.cond]` 取本 ISA 的 **`eq` 码**（数据驱动）；
    // 谱没映射 `eq` 时回落 4 以保持旧行为（过渡态，等 `[lower.Br]` 下放到谱后彻底删掉）。
    let _eq_code: u8 = model
        .cond_ir_codes()
        .into_iter()
        .find(|(n, _)| *n == "eq")
        .map(|(_, c)| c as u8)
        .unwrap_or(4);
    // 可选 `[lower.BrCmp]`：条件值由同块单 use 的整数比较定义时直接比较操作数
    // 并按逆条件跳转到 false（驱动在 `supports_fused_branch_compare()` 为真时
    // 跳过该 Icmp 的常规 lowering）。占位符 `{lhs}`/`{rhs}` = 比较两操作数，
    // `{cc}`/`{cc_inv}` = 比较条件/其逆，`{true}`/`{false}` = 两后继块。
    // 同一键可有多条候选序列（如立即数比较上界谓词 + 通用兜底）。
    // 从 `[[lower.BrCmp]]` 模板中消费 `{lhs}` 的机器指令槽自动推导最小安全融合位宽，
    // 避免 32/64 位比较架构（如 ARM64/RISC-V）误融合未扩展的窄比较。
    let brcmp_min_bits: Option<u32> = model
        .lower_terms
        .as_ref()
        .and_then(|m| m.get("BrCmp"))
        .filter(|list| !list.is_empty())
        .map(|list| {
            let mut min_w: Option<u32> = None;
            for tl in list {
                for line in &tl.insts {
                    let trimmed = line.trim();
                    let mut parts = trimmed.splitn(2, char::is_whitespace);
                    let Some(head) = parts.next() else { continue };
                    let ops_str = parts.next().unwrap_or("");
                    let Some(lhs_pos) = ops_str.split(',').position(|o| o.trim() == "{lhs}") else {
                        continue;
                    };
                    if let Some(cands) = name_to_vn.get(head) {
                        for cand in cands {
                            if let Some((_, _, slot, _)) = cand.operands.get(lhs_pos)
                                && let Some(classes) = slot.classes()
                            {
                                for cls in classes {
                                    let bits = u32::from(cls.bits());
                                    if bits >= 16 {
                                        min_w = Some(min_w.map_or(bits, |cur| cur.min(bits)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            min_w.unwrap_or(16)
        });
    let spec_brcmp_body: Option<TokenStream> = if brcmp_seqs.is_empty() {
        None
    } else {
        let min_bits_lit = brcmp_min_bits.unwrap_or(16);
        let choice = term_seq_choice(&brcmp_seqs, "BrCmp");
        Some(quote! {
            if let Some(forge_ir::ValueDef::Inst(__cmp_ii, 0)) = dfg.value_def(cond_val) {
                let __cmp = dfg.inst_data(*__cmp_ii);
                if __cmp.opcode == forge_ir::Opcode::Icmp && __cmp.block == block {
                    if let Some(forge_ir::Immediate::IntCC(__cc)) =
                        __cmp.immediates.first().copied()
                    {
                        let __lhs = value_to_xreg
                            .get(__cmp.operands[0])
                            .copied()
                            .ok_or_else(|| crate::prelude::IrError::Internal(
                                "branch compare lhs has no virtual register".into(),
                            ))?;
                        let __rhs = value_to_xreg
                            .get(__cmp.operands[1])
                            .copied()
                            .ok_or_else(|| crate::prelude::IrError::Internal(
                                "branch compare rhs has no virtual register".into(),
                            ))?;
                        // 窄比较（宽度 < 16）可能依赖谱的专用窄宽度规则（如 x86 的
                        // CMP_RM8_R），BrCmp 的通用比较模板不保证等价，交回常规路径。
                        if ctx
                            .desc_of(&__lhs)
                            .is_some_and(|__d| u32::from(__d.bits) >= #min_bits_lit)
                        {
                            let __cc_inv = __cc.invert();
                            let __true_block = then_block.index() as i64;
                            let __false_block = else_block.index() as i64;
                            #choice
                        }
                    }
                }
            }
        })
    };
    // v21 W6：谱声明了 `[lower.Br]` 就用谱面序列（未声明则走旧路径）。
    let spec_branch_body: Option<TokenStream> = model
        .lower_terms
        .as_ref()
        .and_then(|m| m.get("Br"))
        .and_then(|v| v.first())
        .map(|_| {
            // 生成期（**在 `quote!` 之外**）算好条件码字面：`Br` 里 `test` 置 ZF ⇒ 条件码
            // 语义固定为本 ISA 的 `eq`/`ne`；谱面写 `{cc}`/`{cc_inv}` 时用它们。
            let cc_of = |ir: &str| -> u8 {
                model
                    .cond_ir_codes()
                    .into_iter()
                    .find(|(n, _)| *n == ir)
                    .map(|(_, c)| c as u8)
                    .unwrap_or(4)
            };
            let cc_eq = cc_of("eq");
            let cc_ne = cc_of("ne");
            // v21 W6+：`__cc`/`__cc_inv` **只在任一 `Br` 候选模板真的用到 `{cc}`/`{cc_inv}`
            // 时才发射**——riscv64 这类"分支条件在助记符/寄存器里"的 ISA 连条件码表都
            // 没有，无条件发射会白白要求 `eq` 有 IR 对应。
            let seq_uses_cc = br_seqs.iter().any(|s| s.uses_cc);
            let cc_bind = if seq_uses_cc {
                quote! {
                    // v21 W6+：终结层的条件码字段也是 **IR 条件枚举**——机器码经
                    // `intcc_of` 折回（`eq`/`ne` 在表里必有 `ir` 对应）。
                    let __cc: forge_ir::IntCC = match intcc_of(#cc_eq) {
                        Some(c) => c,
                        None => {
                            return Err(crate::prelude::IrError::Internal(
                                "条件表里的 `eq` 没有对应的 IR 条件".into(),
                            ));
                        }
                    };
                    let __cc_inv: forge_ir::IntCC = match intcc_of(#cc_ne) {
                        Some(c) => c,
                        None => {
                            return Err(crate::prelude::IrError::Internal(
                                "条件表里的 `ne` 没有对应的 IR 条件".into(),
                            ));
                        }
                    };
                }
            } else {
                quote! {}
            };
            let choice = term_seq_choice(&br_seqs, "Br");
            quote! {
                #spec_brcmp_body
                #cc_bind
                // 条件寄存器（旧硬编码体的 `cond`）：供 `{cond}` 用。
                let __cond = value_to_xreg
                    .get(cond_val)
                    .copied()
                    .ok_or_else(|| crate::prelude::IrError::Internal(
                        "branch condition has no shared virtual register".into()
                    ))?;
                let __true_block = then_block.index() as i64;
                let __false_block = else_block.index() as i64;
                #choice
            }
        });
    // 终结谓词/`{iconst}` 的属性快照：从分支条件的直接同块 Icmp 推导
    // `cond`/`rs1_width`/`rs2_width`/`cmp_width`/`iconst`；每终结符先把
    // `current_const_index` 重置哨兵，避免沿用上一条指令的常量。
    let any_term_when = br_seqs
        .iter()
        .chain(brcmp_seqs.iter())
        .any(|s| s.pred.is_some());
    let any_term_iconst = br_seqs
        .iter()
        .chain(brcmp_seqs.iter())
        .any(|s| s.uses_iconst);
    let term_attrs_setup: TokenStream = if any_term_when || any_term_iconst {
        let attr_closure = if any_term_when {
            quote! {
                let __term_attr = |__name: &str| -> Option<i64> {
                    match __name {
                        "cond" => __term_cond,
                        "rs1_width" | "cmp_width" => __term_w1,
                        "rs2_width" => __term_w2,
                        "iconst" => __term_iconst,
                        _ => None,
                    }
                };
            }
        } else {
            quote! {}
        };
        let silence_unused = if any_term_when {
            quote! {}
        } else {
            quote! { let _ = (__term_cond, __term_w1, __term_w2, __term_iconst); }
        };
        quote! {
            let mut __term_cond: Option<i64> = None;
            let mut __term_w1: Option<i64> = None;
            let mut __term_w2: Option<i64> = None;
            let mut __term_iconst: Option<i64> = None;
            ctx.current_const_index = u32::MAX;
            if let Some(forge_ir::ValueDef::Inst(__term_ii, 0)) = dfg.value_def(cond_val) {
                let __term_cmp = dfg.inst_data(*__term_ii);
                if __term_cmp.opcode == forge_ir::Opcode::Icmp && __term_cmp.block == block {
                    if let Some(forge_ir::Immediate::IntCC(__tcc)) =
                        __term_cmp.immediates.first().copied()
                    {
                        __term_cond = Some(__tcc.code() as i64);
                        if let (Some(&__tlhs), Some(&__trhs)) =
                            (__term_cmp.operands.first(), __term_cmp.operands.get(1))
                        {
                            if let Some(&__lx) = value_to_xreg.get(__tlhs) {
                                __term_w1 = ctx.desc_of(&__lx).map(|__d| __d.bits as i64);
                            }
                            if let Some(&__rx) = value_to_xreg.get(__trhs) {
                                __term_w2 = ctx.desc_of(&__rx).map(|__d| __d.bits as i64);
                            }
                            if let Some(forge_ir::ValueDef::Inst(__term_ci, 0)) =
                                dfg.value_def(__trhs)
                            {
                                let __term_const = dfg.inst_data(*__term_ci);
                                if __term_const.opcode == forge_ir::Opcode::Iconst
                                    && let Some(forge_ir::Immediate::Const(__cid)) =
                                        __term_const.immediates.first().copied()
                                {
                                    __term_iconst = ctx
                                        .constant_pool
                                        .as_ref()
                                        .and_then(|__p| __p.as_i64(__cid));
                                    if __term_iconst.is_some() {
                                        ctx.current_const_index = __cid.raw();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            #silence_unused
            #attr_closure
        }
    } else {
        quote! {}
    };
    let brcmp_min_bits_tok: TokenStream = match brcmp_min_bits {
        Some(bits) => quote! { Some(#bits) },
        None => quote! { None },
    };
    let has_native_rotate = model.lowering.iter().any(|r| r.op == "Rotl")
        && model.lowering.iter().any(|r| r.op == "Rotr");
    let branch_body: TokenStream = if let Some(b) = spec_branch_body {
        b
    } else {
        quote! {
            let _ = __pack;
            Err(crate::prelude::IrError::capability("SPEC_TERMINATOR_MISSING",
                "ISA-DSL branch lowering: 谱缺 `[lower.Br]`（v21 W6：终结序列唯一来源 = 谱面）",
            ))
        }
    };

    // Unreachable terminator（rustc 死代码/oom shim）：按 effect=Trap 标签
    // 收集指令（语义驱动，不做按名探测）——x86 UD2 / riscv EBREAK；
    // 取无操作数形态；缺失 → Unsupported。
    let unreachable_body: TokenStream = match infos
        .iter()
        .find(|i| i.inst.effect.contains(&Effect::Trap) && i.operands.is_empty())
    {
        Some(info) => {
            let vn = &info.vn;
            quote! {
                __pack.push_inst(Inst::#vn);
                Ok(__pack)
            }
        }
        None => quote! {
            let _ = __pack;
            Err(crate::prelude::IrError::capability("SPEC_TERMINATOR_MISSING",
                "ISA-DSL unreachable lowering (no trap inst with effect=Trap)",
            ))
        },
    };

    // 无任何 terminator 指令（riscv 等）→ 直接 Err 版本（避免 __pack 未使用/不可达）
    let term_impl: TokenStream = if has_ret || has_jmp || has_jcc {
        quote! {
            #[allow(unreachable_code)]
            fn lower_terminator(
                &self,
                dfg: &crate::prelude::DataFlowGraph,
                block: crate::prelude::Block,
                value_to_xreg: &crate::prelude::SecondaryMap<crate::prelude::Value, crate::prelude::XReg>,
                block_to_vblock: &crate::prelude::SecondaryMap<crate::prelude::Block, crate::prelude::VBlockId>,
                ctx: &mut crate::prelude::LowerCtx,
            ) -> Result<crate::prelude::InstPacket<Self::Inst>, crate::prelude::IrError> {
                let mut __pack: crate::prelude::InstPacket<Self::Inst> =
                    crate::prelude::InstPacket::new();
                // 终结符是一条指令：按种类分派、用投影取载荷（存储形态对 ISA 不可见）。
                match dfg.term_kind(block) {
                    Some(crate::prelude::TermKind::Return) => {
                        let values: &[crate::prelude::Value] =
                            dfg.term_return_values(block).unwrap_or(&[]);
                        #return_body
                    }
                    Some(crate::prelude::TermKind::Jump) => {
                        let (target, _args) =
                            dfg.term_jump(block).expect("Jump 投影");
                        // 目标块紧接在当前块之后（布局序）时顺序落下即可，不发射显式跳转。
                        if block_to_vblock
                            .get(block)
                            .zip(block_to_vblock.get(target))
                            .is_some_and(|(cur, next)| next.0 == cur.0.saturating_add(1))
                        {
                            return Ok(__pack);
                        }
                        #jump_body
                    }
                    Some(crate::prelude::TermKind::AsmBr) => {
                        // 汇编本体由宿主管线展开；谱只发正常出口的跳转（不依赖布局相邻）。
                        let view = dfg.term_asm_br(block).expect("AsmBr 投影");
                        if view.fallthrough {
                            let target = view.edges[0].target;
                            #jump_body
                        } else {
                            #unreachable_body
                        }
                    }
                    Some(crate::prelude::TermKind::Branch) => {
                        let (cond_val, then_block, _then_args, else_block, _else_args) =
                            dfg.term_branch(block).expect("Branch 投影");
                        #term_attrs_setup
                        #branch_body
                    }
                    Some(crate::prelude::TermKind::Unreachable) => {
                        #unreachable_body
                    }
                    _ => Err(crate::prelude::IrError::capability("SPEC_TERMINATOR_MISSING", "ISA-DSL terminator lowering")),
                }
            }
        }
    } else {
        quote! {
            fn lower_terminator(
                &self,
                _dfg: &crate::prelude::DataFlowGraph,
                _block: crate::prelude::Block,
                _value_to_xreg: &crate::prelude::SecondaryMap<crate::prelude::Value, crate::prelude::XReg>,
                _block_to_vblock: &crate::prelude::SecondaryMap<crate::prelude::Block, crate::prelude::VBlockId>,
                _ctx: &mut crate::prelude::LowerCtx,
            ) -> Result<crate::prelude::InstPacket<Self::Inst>, crate::prelude::IrError> {
                Err(crate::prelude::IrError::capability("SPEC_TERMINATOR_MISSING", "ISA-DSL terminator lowering"))
            }
        }
    };

    // 操作数符号预绑定见 `lower_inst`（分派前一次算好，作为参数传给各片段）。
    // 树型匹配（S6）：静态 PatternSpec 表 + patterns()/lower_pattern() 方法。
    // 无 树型匹配 → (空, 空)，impl 里不 splice 任何东西（trait 缺省兜底）。
    let (mut pattern_statics, pattern_methods) = gen_patterns(infos, &name_to_vn, model)?;
    pattern_statics.extend(term_statics);

    let main = quote! {
        /// 谓词属性 `elem` 的数值映射（标量类型；向量元素在 Phase 6 扩展）。
        fn elem_id_of(t: crate::prelude::TypeId) -> i64 {
            match t {
                crate::prelude::TypeId::F32 => 1,
                crate::prelude::TypeId::F64 => 2,
                crate::prelude::TypeId::I32 => 3,
                crate::prelude::TypeId::I64 => 4,
                crate::prelude::TypeId::I8 => 5,
                crate::prelude::TypeId::I16 => 6,
                _ => 0,
            }
        }

        #(#pattern_statics)*

        #lowering_attrs

        pub struct Lowering;

        impl Lowering {
            fn select_rule(
                __ac: &mut __AC<'_>,
                ctx: &crate::prelude::LowerCtx,
            ) -> Result<usize, &'static str> {
                // 查询和发射各自持有一份调用缓存；裁决与失败诊断共用它，
                // 不在同一次 lower_inst 中重复计算类型或原子属性。
                // 每条 op 的裁决在独立片段里（S1.2：`__select_<op>`）。
                match __ac.op {
                    #(#select_dispatch)*
                    _ => Err(""),
                }
            }

            /// 无匹配规则的统一诊断（所有 `__lower_<op>` 片段共用，S1.2 去重）。
            fn __missing_rule(
                __ac: &mut __AC<'_>,
                ctx: &crate::prelude::LowerCtx,
                op_name: &'static str,
                feature_error: &str,
            ) -> crate::prelude::IrError {
                let __a = __ac.missing_rule_attrs(ctx);
                crate::prelude::IrError::capability(
                    "SPEC_LOWERING_RULE_MISSING",
                    format!("DSL lowering: {} no matching rule（attrs:{__a}）{feature_error}", op_name),
                )
            }
        }

        impl crate::machine::lowering::TargetLowering for Lowering {
            type Inst = Inst;

            fn fused_branch_compare_min_bits(&self) -> Option<u32> {
                #brcmp_min_bits_tok
            }

            fn supports_native_rotate(&self) -> bool {
                #has_native_rotate
            }

            fn has_declared_rule(
                &self,
                op: &crate::prelude::Opcode,
                args: &[crate::prelude::XReg],
                results: &[crate::prelude::XReg],
                ctx: &crate::prelude::LowerCtx,
            ) -> bool {
                let mut __ac = __AC::new(op, args, results);
                Self::select_rule(&mut __ac, ctx).is_ok()
            }

            fn lower_inst(
                &self,
                op: &crate::prelude::Opcode,
                args: &[crate::prelude::XReg],
                results: &[crate::prelude::XReg],
                ctx: &mut crate::prelude::LowerCtx,
            ) -> Result<crate::prelude::InstPacket<Self::Inst>, crate::prelude::IrError> {
                // 操作数预绑定在分派前算一次（保持历史语义：即使某条 op 用不到，
                // `alloc_xreg` 的调用顺序也不变）。
                let rd = results.first().copied().unwrap_or_else(|| ctx.alloc_xreg(__DEFAULT_GPR_CLASS));
                let rd2 = results.get(1).copied().unwrap_or_else(|| ctx.alloc_xreg(__DEFAULT_GPR_CLASS));
                #op_binds
                // 谓词属性源（S8d）：整个 `lower_inst` 调用共用一份；
                // 被谓词引用到的属性才会被算（每次调用每属性最多算一次）。
                let mut __ac = __AC::new(op, args, results);
                // 每条 op 的发射序列在独立片段里（S1.2：`__lower_<op>`）。
                match op {
                    #(#lower_dispatch)*
                    // 兜底必须**点名** op + 关键属性（旧文本只有 "DSL lowering"，盲猜过两轮）：
                    // 没规则 = 谱能力缺口，报错里给 Opcode 的 Debug 名与谓词属性快照。
                    _ => {
                        let __a = __ac.missing_rule_attrs(ctx);
                        Err(crate::prelude::IrError::capability(
                            "SPEC_LOWERING_RULE_MISSING",
                            format!("DSL lowering: 谱里没有 op {op:?} 的规则（attrs:{__a}）"),
                        ))
                    }
                }
            }

            #term_impl

            #pattern_methods
        }
    };

    Ok(LoweringParts { main, fragments })
}

// ─────────────────────── 树型匹配（S6）───────────────────────

/// 单个 pattern 的静态数据引用（emit 完成后记录，供裁决序引用）。
struct PatternEmit {
    root_op: syn::Ident,
    root_args: syn::Ident,
    when: Option<syn::Ident>,
    var_count: u8,
    nodes: u16,
    guard_leaves: u8,
    name_lit: syn::LitStr,
    rewritten: Vec<String>,
    features: TemplateFeatures,
    instructions: Vec<TokenStream>,
}

/// `树型匹配.when` 的宽度提示（与 lowering 规则同构：`eq = ["rs1_width", N]`）。
pub(crate) fn pattern_width_hint(p: &Pattern) -> Option<u32> {
    let pred = pred::parse(p.when.as_ref()?).ok()?;
    pred_width_hint(&pred)
}

/// DSL `CmpOp` → 运行期 `PatCmp` 变体名。
fn pat_cmp_ident(op: &CmpOp) -> syn::Ident {
    let s = match op {
        CmpOp::Eq => "Eq",
        CmpOp::Ne => "Ne",
        CmpOp::Lt => "Lt",
        CmpOp::Le => "Le",
        CmpOp::Gt => "Gt",
        CmpOp::Ge => "Ge",
    };
    format_ident!("{s}")
}

/// DSL `Pred` → 运行期 `PatPred` 静态表达式（emit 静态项，返回其 ident）。
fn emit_pat_pred(
    pred: &Pred,
    pfx: &str,
    seq: &mut usize,
    out: &mut Vec<TokenStream>,
) -> syn::Ident {
    let name = format_ident!("{pfx}_W{}", *seq);
    *seq += 1;
    match pred {
        Pred::Cmp(op, attr, v) => {
            let cmp = pat_cmp_ident(op);
            let attr_lit = syn::LitStr::new(attr, proc_macro2::Span::call_site());
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::Cmp {
                        cmp: crate::machine::pattern::PatCmp::#cmp,
                        attr: #attr_lit,
                        v: #v,
                    };
            });
        }
        Pred::In(attr, vals) => {
            let attr_lit = syn::LitStr::new(attr, proc_macro2::Span::call_site());
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::In {
                        attr: #attr_lit,
                        vs: &[ #(#vals),* ],
                    };
            });
        }
        Pred::Range(attr, lo, hi) => {
            let attr_lit = syn::LitStr::new(attr, proc_macro2::Span::call_site());
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::Range {
                        attr: #attr_lit,
                        lo: #lo,
                        hi: #hi,
                    };
            });
        }
        Pred::IsPow2(attr) => {
            let attr_lit = syn::LitStr::new(attr, proc_macro2::Span::call_site());
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::IsPow2 { attr: #attr_lit };
            });
        }
        Pred::FitsSigned(attr, bits) => {
            let attr_lit = syn::LitStr::new(attr, proc_macro2::Span::call_site());
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::FitsSigned {
                        attr: #attr_lit,
                        bits: #bits,
                    };
            });
        }
        Pred::FitsUnsigned(attr, bits) => {
            let attr_lit = syn::LitStr::new(attr, proc_macro2::Span::call_site());
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::FitsUnsigned {
                        attr: #attr_lit,
                        bits: #bits,
                    };
            });
        }
        Pred::Not(p) => {
            let sub = emit_pat_pred(p, pfx, seq, out);
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred =
                    crate::machine::pattern::PatPred::Not(&#sub);
            });
        }
        Pred::And(ps) | Pred::Or(ps) => {
            let subs: Vec<syn::Ident> =
                ps.iter().map(|p| emit_pat_pred(p, pfx, seq, out)).collect();
            let ctor = if matches!(pred, Pred::And(_)) {
                quote! { crate::machine::pattern::PatPred::All(&[ #(#subs),* ]) }
            } else {
                quote! { crate::machine::pattern::PatPred::Any(&[ #(#subs),* ]) }
            };
            out.push(quote! {
                static #name: crate::machine::pattern::PatPred = #ctor;
            });
        }
    }
    name
}

/// 一条已生成终结候选序列：可选 `when` 谓词静态名、发射片段、模板特征。
struct TermSeqEmit {
    pred: Option<syn::Ident>,
    seq: Vec<TokenStream>,
    uses_cc: bool,
    uses_iconst: bool,
}

/// 收集某个终结 op 的全部候选序列，按 `priority` 降 → `when` 叶子数降 → 声明序升
/// 排序（与 op 规则/树模式同一裁决口径）。`when` 编译成 `PatPred` 静态量。
fn gen_term_seqs(
    op: &str,
    model: &IsaModel,
    infos: &[InstInfo],
    name_to_vn: &std::collections::HashMap<&str, Vec<&InstInfo>>,
    ph: &super::placeholder::PlaceholderTable,
    statics: &mut Vec<TokenStream>,
) -> Result<Vec<TermSeqEmit>, String> {
    let Some(list) = model.lower_terms.as_ref().and_then(|m| m.get(op)) else {
        return Ok(Vec::new());
    };
    let mut items: Vec<(usize, i32, u8, Option<Pred>)> = Vec::with_capacity(list.len());
    for (i, tl) in list.iter().enumerate() {
        let pred = match &tl.when {
            Some(v) => Some(pred::parse(v).map_err(|e| format!("[[lower.{op}]].when: {e}"))?),
            None => None,
        };
        let leaves = pred
            .as_ref()
            .map(|p| pred::leaf_count(p).min(u8::MAX as usize) as u8)
            .unwrap_or(0);
        items.push((i, tl.priority, leaves, pred));
    }
    items.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut out = Vec::with_capacity(items.len());
    for (order, _, _, pred) in items {
        let tl = &list[order];
        let seq = gen_lowering_insts(&tl.insts, infos, name_to_vn, None, ph, model)?;
        let pred_ident = pred.as_ref().map(|p| {
            let mut wseq = 0usize;
            emit_pat_pred(p, &format!("__TERM_{op}_{order}"), &mut wseq, statics)
        });
        let uses_cc = tl
            .insts
            .iter()
            .any(|i| i.contains("{cc}") || i.contains("{cc_inv}"));
        let uses_iconst = tl.insts.iter().any(|i| i.contains("{iconst}"));
        out.push(TermSeqEmit {
            pred: pred_ident,
            seq,
            uses_cc,
            uses_iconst,
        });
    }
    Ok(out)
}

/// 生成一条终结候选列表的运行时选择：首个谓词命中者发射并 `return Ok(__pack)`；
/// 无 `when` 的兜底序列无条件发射；全不命中走明确的缺规则错误（fail-closed）。
fn term_seq_choice(seqs: &[TermSeqEmit], op: &str) -> TokenStream {
    let mut out = TokenStream::new();
    for s in seqs {
        let seq = &s.seq;
        if let Some(pred) = &s.pred {
            out.extend(quote! {
                if crate::machine::pattern::eval_pat_pred(&#pred, &__term_attr) {
                    #(#seq)*
                    return Ok(__pack);
                }
            });
        } else {
            out.extend(quote! {
                #(#seq)*
                return Ok(__pack);
            });
        }
    }
    let msg = format!("DSL lowering: [[lower.{op}]] no matching terminator sequence");
    out.extend(quote! {
        return Err(crate::prelude::IrError::capability(
            "SPEC_LOWERING_RULE_MISSING",
            #msg,
        ));
    });
    out
}

/// 匹配树 → 运行期 `PatTerm` 静态（emit 静态项，返回该 Op 节点的 args 切片 ident）。
fn emit_pat_terms(
    node: &MatchNode,
    pfx: &str,
    op_seq: &mut usize,
    var_seq: &mut u8,
    out: &mut Vec<TokenStream>,
) -> syn::Ident {
    let MatchNode::Op { name: _, args, .. } = node else {
        unreachable!("emit_pat_terms 仅对 Op 节点调用（根已由 validate 保证非 Var）");
    };
    let mut exprs: Vec<TokenStream> = Vec::new();
    for child in args {
        match child {
            MatchNode::Var(_) => {
                let n = *var_seq;
                *var_seq += 1;
                exprs.push(quote! { crate::machine::pattern::PatTerm::Var(#n) });
            }
            MatchNode::Const(v) => {
                exprs.push(quote! { crate::machine::pattern::PatTerm::Const(#v) });
            }
            MatchNode::ConstVar(_) => {
                unreachable!("ConstVar 应在解析期 expand_patterns 阶段完成特化展开");
            }
            MatchNode::Op { name: sub, .. } => {
                let sub_ident = format_ident!("{sub}");
                let sub_args = emit_pat_terms(child, pfx, op_seq, var_seq, out);
                exprs.push(quote! {
                    crate::machine::pattern::PatTerm::Op {
                        op: crate::prelude::Opcode::#sub_ident,
                        args: #sub_args,
                    }
                });
            }
        }
    }
    let name = format_ident!("{pfx}_T{}", *op_seq);
    *op_seq += 1;
    out.push(quote! {
        static #name: &'static [crate::machine::pattern::PatTerm] = &[ #(#exprs),* ];
    });
    name
}

/// `树型匹配` → 静态 PatternSpec 表 + `patterns()` / `lower_pattern()` 方法。
///
/// 无 `树型匹配` → 返回 (空, 空)：`patterns()`/`lower_pattern()` 走 trait 缺省
/// （`&[]` / Unsupported），生成代码零开销。
fn gen_patterns(
    infos: &[InstInfo],
    name_to_vn: &std::collections::HashMap<&str, Vec<&InstInfo>>,
    model: &IsaModel,
) -> Result<(Vec<TokenStream>, TokenStream), String> {
    if model.pattern.is_empty() {
        return Ok((Vec::new(), TokenStream::new()));
    }
    let ph = super::placeholder::PlaceholderTable::from_model(model)?;

    let mut statics: Vec<TokenStream> = Vec::new();
    let mut emitted: Vec<PatternEmit> = Vec::new();
    let mut max_op_idx: usize = 0;

    for (i, p) in model.pattern.iter().enumerate() {
        let path = format!("[[lower.{}]]", p.name.as_deref().unwrap_or("<op>"));
        let tree = match_tree::parse(&p.r#match).map_err(|e| format!("{path}.match: {e}"))?;
        let mut vars = Vec::new();
        match_tree::leaf_vars(&tree, &mut vars);

        // 叶变量 → 树 DFS 序 `{N}` 改写（`{a}`→`{0}`、`{b}`→`{1}`…）
        let rewritten = rewrite_pattern_templates(&p.insts, &vars);
        // 该 pattern 用到的最大编号操作数（{0}/{1}/… → rs1/rs2/…）
        for t in &rewritten {
            for tok in t.split(['{', '}']).skip(1).step_by(2) {
                if let Ok(n) = tok.parse::<usize>() {
                    max_op_idx = max_op_idx.max(n);
                }
            }
        }

        let pfx = format!("__PAT_{i}");
        let mut op_seq = 0usize;
        let mut var_seq = 0u8;
        let root_args = emit_pat_terms(&tree, &pfx, &mut op_seq, &mut var_seq, &mut statics);
        let root_op = match &tree {
            MatchNode::Op { name, .. } => format_ident!("{name}"),
            MatchNode::Var(_) | MatchNode::Const(_) | MatchNode::ConstVar(_) => unreachable!(),
        };
        let var_count = var_seq;
        let nodes = op_seq as u16;
        let (when, guard_leaves) = match &p.when {
            None => (None, 0u8),
            Some(v) => {
                let pred = pred::parse(v).map_err(|e| format!("{path}.when: {e}"))?;
                let gl = pred::leaf_count(&pred) as u8;
                let mut wseq = 0usize;
                let w = emit_pat_pred(&pred, &pfx, &mut wseq, &mut statics);
                (Some(w), gl)
            }
        };

        let resolved = resolve_lowering_insts(&rewritten, name_to_vn, pattern_width_hint(p), &ph)?;
        let features = TemplateFeatures::from_resolved(&resolved);
        let instructions = gen_resolved_lowering(&resolved, infos, &ph, model)?;
        emitted.push(PatternEmit {
            root_op,
            root_args,
            when,
            var_count,
            nodes,
            guard_leaves,
            name_lit: syn::LitStr::new(&format!("pattern_{i}"), proc_macro2::Span::call_site()),
            rewritten,
            features,
            instructions,
        });
    }

    // 裁决序：与校验器共读 `IsaModel::pattern_order()`（v18 S5c 起统一）——
    // (`priority` 降, 匹配树 Op 节点数降, `when` 叶子数降, 声明序升)。
    // `emitted` 按声明序构建，故其下标 == `树型匹配` 声明下标。
    let order: Vec<usize> = model.pattern_order()?;

    // PatternSpec 表（按裁决序）。
    let entries: Vec<TokenStream> = order
        .iter()
        .map(|&i| {
            let e = &emitted[i];
            let when = match &e.when {
                Some(w) => quote! { Some(&#w) },
                None => quote! { None },
            };
            let name = &e.name_lit;
            let op = &e.root_op;
            let args = &e.root_args;
            let vc = e.var_count;
            let nd = e.nodes;
            let gl = e.guard_leaves;
            let features = e.features.statics();
            quote! {
                crate::machine::pattern::PatternSpec {
                    name: #name,
                    op: crate::prelude::Opcode::#op,
                    args: #args,
                    when: #when,
                    var_count: #vc,
                    nodes: #nd,
                    guard_leaves: #gl,
                    features: #features,
                }
            }
        })
        .collect();
    statics.push(quote! {
        static __PATTERNS: &'static [crate::machine::pattern::PatternSpec] = &[ #(#entries),* ];
    });

    // lower_pattern 分派臂（按裁决序；名字 = 声明序 `pattern_{i}`）。
    let arms: Vec<TokenStream> = order
        .iter()
        .map(|&i| {
            let e = &emitted[i];
            let name = &e.name_lit;
            let inst_toks = &e.instructions;
            // 临时预声明 + clobber（与 lowering 规则 arm 同构）
            let mut t_binds: Vec<TokenStream> = Vec::new();
            let mut tf_binds: Vec<TokenStream> = Vec::new();
            for (var, cls) in super::placeholder::collect_temps(&ph, &e.rewritten) {
                let vid = format_ident!("{var}");
                match cls {
                    super::placeholder::PhTemp::Gpr => {
                        t_binds.push(quote! { let #vid = ctx.alloc_xreg(__DEFAULT_GPR_CLASS); });
                    }
                    super::placeholder::PhTemp::Fpr => {
                        tf_binds.push(quote! { let #vid = ctx.alloc_xreg(__DEFAULT_FPR_CLASS); });
                    }
                }
            }
            let t_bind: TokenStream = if t_binds.is_empty() {
                quote! {}
            } else {
                quote! { #(#t_binds)* }
            };
            let tf_bind: TokenStream = if tf_binds.is_empty() {
                quote! {}
            } else {
                quote! { #(#tf_binds)* }
            };
            let clobbers = collect_phys_clobbers(&e.rewritten, infos, model)?;
            let clobber_set: TokenStream = if clobbers.is_empty() {
                quote! {}
            } else {
                quote! { ctx.current_clobbers = vec![#(#clobbers),*]; }
            };
            Ok(quote! {
                #name => {
                    #t_bind
                    #tf_bind
                    #clobber_set
                    #(#inst_toks)*
                    Ok(__pack)
                }
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    // 所有 pattern 模板用到的最大 {N} → rs1..rsN 预绑定。
    let op_binds: TokenStream = (0..=max_op_idx)
        .map(|i| {
            let rsn = format_ident!("rs{}", i + 1);
            quote! {
                let #rsn = args.get(#i).copied().unwrap_or_else(|| ctx.alloc_xreg(__DEFAULT_GPR_CLASS));
            }
        })
        .collect();

    let methods = quote! {
        fn patterns(&self) -> &'static [crate::machine::pattern::PatternSpec] {
            &__PATTERNS
        }

        fn lower_pattern(
            &self,
            pattern_name: &str,
            args: &[crate::prelude::XReg],
            results: &[crate::prelude::XReg],
            ctx: &mut crate::prelude::LowerCtx,
        ) -> Result<crate::prelude::InstPacket<Self::Inst>, crate::prelude::IrError> {
            // 直接调用 lower_pattern 也必须在分配临时值、改 clobber 之前检查能力。
            let spec = __PATTERNS.iter().find(|spec| spec.name == pattern_name)
                .ok_or_else(|| crate::prelude::IrError::Internal(
                    "ISA-DSL lower_pattern: unknown pattern name".into()
                ))?;
            if !spec.is_available(&ctx.target_features) {
                return Err(crate::prelude::IrError::capability(
                    "SPEC_LOWERING_RULE_MISSING",
                    format!("DSL pattern {} requires unavailable target features: {:?}", pattern_name, spec.features),
                ));
            }
            let rd = results.first().copied().unwrap_or_else(|| ctx.alloc_xreg(__DEFAULT_GPR_CLASS));
            let rd2 = results.get(1).copied().unwrap_or_else(|| ctx.alloc_xreg(__DEFAULT_GPR_CLASS));
            #op_binds
            let mut __pack = crate::prelude::InstPacket::new();
            match pattern_name {
                #(#arms,)*
                _ => Err(crate::prelude::IrError::Internal("ISA-DSL lower_pattern: unknown pattern name".into())),
            }
        }
    };

    Ok((statics, methods))
}

/// 调用点 ABI 包装与目标模板独立：参数搬运 → 声明序列 → 结果搬运。
/// 多指令序列及扩展裁决共用普通 lowering，符号身份由上下文符号表交付。
fn gen_call_lowering(op_name: &str, instructions: TokenStream) -> TokenStream {
    // 调用计划的读取、真实类型投影及布局检查由公共运行时统一负责。
    // 已物化边界直接消费原计划，其余路径由请求拥有的 planner 分类。
    // 生成器不再把缺少描述的值猜成栈槽宽整数，也不复制 byval/HFA 投影逻辑。
    //
    // `CallIndirect` 的 `args[0]` 是被调方指针、**不占 ABI 位置**（与实参循环同口径）。
    let shape_args: TokenStream = if op_name == "CallIndirect" {
        quote! { args.get(1..).ok_or_else(|| crate::IrError::Internal(
        "indirect call is missing its target address".into()))? }
    } else {
        quote! { args }
    };
    let plan_setup: TokenStream = quote! {
        let __shape_args: &[crate::prelude::XReg] = #shape_args;
        let __cl = ctx.call_plan(__shape_args, results)?;
        // 传出区是调用计划的完整要求，与有没有参数实际落栈无关。Win64 即使
        // 零参数也允许被调方写满 shadow space；漏留会覆盖调用者 spill/局部变量。
        // 其他 ABI 的大小、槽宽与对齐同样只消费计划，不能按宿主位宽或参数计数重算。
        ctx.max_stack_arg_bytes = ctx.max_stack_arg_bytes.max(__cl.stack.arg_area_bytes);
    };
    // 协议值必须先成为普通 SSA 常量；这里不再计算计数或直接选择立即数指令。
    let va_meta_stmt: TokenStream = quote! {
        if !__cl.hidden.variadic.is_empty() {
            return Err(crate::IrError::Unsupported("variadic metadata must be materialized before lowering".into()));
        }
    };
    let read_result =
        super::abi_moves::transfer(quote! { __result }, quote! { __source.preg() }, false);
    let ret_move = quote! {
        // 实际返回槽只读被调方计划，不能用 caller 的约定槽或类内编号 0 代替。
        let __ret_regs: Vec<_> = __cl.ret.reg_refs().collect();
        if !__ret_regs.is_empty() {
            if results.len() != __ret_regs.len() {
                return Err(crate::IrError::Unsupported("call result count differs from ABI registers".into()));
            }
            for (&__result, __source) in results.iter().zip(__ret_regs) {
                #read_result
            }
        } else if !results.is_empty() {
            return Err(crate::IrError::Unsupported("call result requires materialized ABI placement".into()));
        }
    };
    let arg_loop = arg_move_loop();
    quote! {
        #plan_setup
        // 被调方计划覆盖全部寄存器类；模板固定写随后合并，不能按参数池猜破坏集。
        ctx.current_clobbers = __cl.clobbers.iter().map(|r| r.physical()).collect();
        if matches!(&__cl.ret, crate::machine::abi_model::RetLoc::Indirect { .. }) {
            return Err(crate::IrError::Unsupported("indirect call result must be materialized before lowering".into()));
        }
        #arg_loop
        #va_meta_stmt
        #instructions
        #ret_move
    }
}

/// 参数 → ABI 落点搬运（v20 A5-3：**按被调方布局**发射，不再按谱面 `[abi].arg_class` 数寄存器）。
///
/// 逐实参读 `__cl.arg(__i)` 的 `ArgPlace`：
///
/// - `Reg { class, index }`：目标寄存器由布局给（"第几个参数进哪个寄存器"由引擎按约定算好），
///   搬运指令由机器能力按物理落点、源分配池、对象位宽与扩展选择。
/// - 间接参数只留下已经物化的指针；指针落栈的存储也已完成，不保留对象复制分支。
/// - 栈实参已按原始计划物化为 IR Store/Fstore，这里不再选择固定宽度访存指令。
/// - `Ignore`：跳过。
/// - 其余（`RegPair`/`RegGroup`/尚未物化的栈指针 `Indirect`）明确拒绝（A6 缺口；
///   旧实现会把它们静默塞进整数寄存器——那才是真错值）。
fn arg_move_loop() -> TokenStream {
    let reg_dispatch = super::abi_moves::transfer(quote! { __a }, quote! { __dst }, true);
    quote! {
        // 逐实参：落点全部来自 `__cl`（调用点 plan）。
        for (__i, &__a) in __shape_args.iter().enumerate() {
            let __place = match __cl.arg(__i as u32) {
                Some(__ca) => __ca.place.clone(),
                None => {
                    return Err(crate::prelude::IrError::capability("ABI_PLAN_UNAVAILABLE",
                        "ISA-DSL call: 调用点布局缺这个实参的落点",
                    ));
                }
            };
            match __place {
                // 落点分类走**访问器**（v23 M2：`Placement` 的变体划分是引擎的分类细节，
                // 发射端只问"哪个寄存器 / 指针在哪 / 栈上什么偏移"）——生成物因此不必穷举
                // 枚举，也不会因为引擎将来加一个变体而静默走错分支。
                __p if __p.as_reg().is_some() => {
                    let (class, index) = {
                        let __r = __p.as_reg().expect("上面刚判过");
                        (__r.class, __r.slot)
                    };
                    let __dst = forge_ir::PReg::new(index, class);
                    // 两端真实身份交给机器能力，掩码／向量不需在核心增加分支。
                    #reg_dispatch
                    // 附加副本由 ABI 计划给出，复用源 vreg 按位搬运，不能再竞争参数位置。
                    for __copy in __cl.arg(__i as u32).into_iter().flat_map(|a| &a.copies) {
                        if __copy.part != 0 {
                            return Err(crate::prelude::IrError::capability("ABI_PLACEMENT_UNEMITTED",
                                "ISA-DSL call: 载体副本尚未投影到单值参数"));
                        }
                        let __dst = __copy.reg.preg();
                        #reg_dispatch
                    }
                }
                crate::machine::abi_model::Placement::Ignore => {}
                other => {
                    return Err(crate::prelude::IrError::capability("ABI_PLACEMENT_UNEMITTED", format!(
                        "ISA-DSL call: 调用点布局落点尚未物化（RegPair/RegGroup/栈指针 Indirect 等，A6）：{other:?}"
                    )));
                }
            }
        }
    }
}
/// 角色对应的指令名；缺角色 → 带角色名的错误；**同类多条 → 明确要求按需解析**。
///
/// 只看**裸声明**（没写 `class` 的那些）：写了限定就说明"这个能力按寄存器类分派"，
/// 调用方必须走 [`role_name_for_class`]。
pub(crate) fn role_name(infos: &[InstInfo], role: Role) -> Result<String, String> {
    let hits: Vec<&InstInfo> = infos
        .iter()
        .filter(|i| {
            i.inst
                .roles
                .iter()
                .any(|d| d.is(role) && d.class().is_none())
        })
        .collect();
    match hits.as_slice() {
        [] => {
            // 没有裸声明：要么完全没申报，要么只按寄存器类申报了——把已声明的
            // 形状列出来，免得作者以为"写了角色却不生效"。
            let mut qualified: Vec<String> = infos
                .iter()
                .flat_map(|i| i.inst.roles.iter())
                .filter(|d| d.is(role))
                .map(|d| d.to_string())
                .collect();
            qualified.sort();
            qualified.dedup();
            if qualified.is_empty() {
                Err(format!("本 ISA 未声明 roles = [\"{role}\"] 的指令"))
            } else {
                Err(format!(
                    "角色 \"{role}\" 只有带类限定的声明（{}）——必须按寄存器类（role_name_for_class）解析",
                    qualified.join(" / ")
                ))
            }
        }
        [one] => Ok(one.inst.name.clone()),
        many => Err(format!(
            "角色 \"{role}\" 有 {} 条裸声明（{}）——同一能力要么唯一，要么写明 class",
            many.len(),
            many.iter()
                .map(|i| i.inst.name.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        )),
    }
}

/// 按 **(角色, 寄存器类)** 取指令名（v20 A6）：先找类限定匹配的声明，
/// 没有则检查裸声明的值寄存器类；裸声明不代表可跨寄存器文件搬运。
///
/// 用于"同一个能力在 GPR 与 FPR 上要用不同指令"的场合（arm64 的帧内保存：
/// GPR 走 `STURX`、FPR 走 `STURD`）。选不到 → `None`，由调用方决定
/// `Unsupported` 还是一整类都能用的裸声明回退。
pub(crate) fn role_name_for_class(
    infos: &[InstInfo],
    role: Role,
    class: crate::dsl::model::RoleClass,
) -> Option<String> {
    let matches = |want: Option<crate::dsl::model::RoleClass>| -> Option<String> {
        let hits: Vec<&InstInfo> = infos
            .iter()
            .filter(|i| i.inst.roles.iter().any(|d| d.is(role) && d.class() == want))
            .collect();
        match hits.as_slice() {
            [one] => Some(one.inst.name.clone()),
            _ => None,
        }
    };
    matches(Some(class)).or_else(|| {
        let name = matches(None)?;
        let info = infos.iter().find(|i| i.inst.name == name)?;
        // 第一个 Reg 是保存/装载的值，后续 Reg 是地址。只检查值槽，
        // 否则 FPR store 的 GPR 基址会被误当成支持 GPR 数据的证据。
        let slot = &info
            .operands
            .iter()
            .find(|(_, _, s, _)| s.kind == OperandKind::Reg)?
            .2;
        slot.classes()?
            .iter()
            .any(|c| {
                matches!(
                    (class, c),
                    (RoleClass::Gpr, RegClass::GPR(_)) | (RoleClass::Fpr, RegClass::FPR(_))
                )
            })
            .then_some(name)
    })
}

/// 从 lowering 规则的 `when` 谓词提取宽度提示（`eq = ["rs1_width", N]` → Some(N)），
/// 供 [`gen_lowering_insts`] 候选按槽类宽度过滤（32 位规则优先 gpr32 槽形式）。
pub(crate) fn lowering_width_hint(rule: &Lowering) -> Option<u32> {
    let pred = pred::parse(rule.when.as_ref()?).ok()?;
    pred_width_hint(&pred)
}

fn pred_width_hint(p: &Pred) -> Option<u32> {
    match p {
        Pred::And(ps) => ps.iter().find_map(pred_width_hint),
        // 提示必须由整个谓词蕴含；一个析取分支或否定内部的宽度不能裁掉候选。
        Pred::Or(ps) => {
            let width = ps.first().and_then(pred_width_hint)?;
            ps.iter()
                .all(|p| pred_width_hint(p) == Some(width))
                .then_some(width)
        }
        // `rs1_width` 谓词的值是**位**（v21 W1：与 `RegClass::bits()` 同口径）。
        Pred::Cmp(CmpOp::Eq, name, v) if name == "rs1_width" => Some(*v as u32),
        _ => None,
    }
}

fn instruction_references<'a, 'm>(
    infos: &'a [InstInfo<'m>],
) -> std::collections::HashMap<&'a str, Vec<&'a InstInfo<'m>>> {
    let mut refs: std::collections::HashMap<&str, Vec<&InstInfo>> = Default::default();
    for info in infos {
        refs.entry(&info.inst.name).or_default().push(info);
        if let Some(name) = &info.inst.reference {
            refs.entry(name).or_default().push(info);
        }
    }
    refs
}

/// 模板只解析一次；能力条件和实际构造共用已经按操作数形状、宽度排序的候选。
/// 不从助记符、宿主架构或位宽猜扩展，也不要求 lower 再抄一份 requires。
struct ResolvedTemplate<'a, 'm> {
    text: &'a str,
    name: &'a str,
    operands: &'a str,
    candidates: Vec<&'a InstInfo<'m>>,
}

/// 普通调用候选的控制流必须一致，避免功能查询选中不能兑现 ABI 包装的模板。
fn validate_call_templates(rule: &Lowering, templates: &[ResolvedTemplate]) -> Result<(), String> {
    if !matches!(rule.op.as_str(), "Call" | "CallIndirect") {
        return Ok(());
    }
    let mut calls = 0;
    for template in templates {
        let call = template.candidates[0].inst.effect.contains(&Effect::Call);
        if template.candidates.iter().any(|candidate| {
            let effects = &candidate.inst.effect;
            effects.contains(&Effect::Call) != call
                || effects.contains(&Effect::Ret)
                || !call
                    && effects
                        .iter()
                        .any(|e| matches!(e, Effect::Jump | Effect::Branch))
        }) {
            return Err(format!(
                "[lower.{}]: 调用模板候选必须具有一致的调用效果，禁止其他控制流",
                rule.op
            ));
        }
        calls += usize::from(call);
    }
    if calls != 1 {
        return Err(format!(
            "[lower.{}]: 调用序列必须恰好包含一条 Call 效果指令",
            rule.op
        ));
    }
    Ok(())
}

/// 固定片段的物理落点与调用边界在生成期验证，不能等到某个模型首次运行才报错。
fn validate_fixed_templates(
    rule: &Lowering,
    templates: &[ResolvedTemplate],
    model: &IsaModel,
) -> Result<(), String> {
    let Some(sequence) = &rule.fixed_sequence else {
        return Ok(());
    };
    let [start, end] = super::fixed_sequence::bounds(rule)?;
    let branches = super::fixed_sequence::branch_indices(rule)?;
    let region = templates
        .get(start..end)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| {
            format!(
                "[lower.{}].fixed_sequence: range 必须是非空的 insts 半开范围",
                rule.op
            )
        })?;
    let mut call = false;
    for (index, template) in region.iter().enumerate() {
        let local = branches.iter().any(|link| link[0] == index);
        for candidate in &template.candidates {
            let effects = &candidate.inst.effect;
            let branch = effects
                .iter()
                .any(|e| matches!(e, Effect::Branch | Effect::Jump));
            if effects.contains(&Effect::Ret) || branch != local {
                return Err(format!(
                    "[lower.{}].fixed_sequence: 控制流必须声明受检局部分支，禁止返回或非分支来源",
                    rule.op
                ));
            }
            if local {
                let labels: Vec<_> = candidate
                    .operands
                    .iter()
                    .filter(|(_, _, slot, _)| slot.kind == OperandKind::Label)
                    .collect();
                if labels.len() != 1 {
                    return Err(format!(
                        "[lower.{}].fixed_sequence: 局部分支必须只有一个标签操作数",
                        rule.op
                    ));
                }
                // 局部目标由 branches 唯一指定；模板零值仅为合法编码占位，
                // 禁止混入外部符号、IR 块号或另一份偏移计算。
                let label_index = candidate
                    .operands
                    .iter()
                    .position(|(_, _, slot, _)| slot.kind == OperandKind::Label)
                    .unwrap();
                if template.operands.split(',').nth(label_index).map(str::trim) != Some("0") {
                    return Err(format!(
                        "[lower.{}].fixed_sequence: 局部分支标签必须使用零占位",
                        rule.op
                    ));
                }
                if candidate.inst.reloc.is_some() {
                    return Err(format!(
                        "[lower.{}].fixed_sequence: 局部分支不能携带外部重定位声明",
                        rule.op
                    ));
                }
            }
            call |= effects.contains(&Effect::Call);
            for (token, (_, _, slot, _)) in template
                .operands
                .split(',')
                .map(str::trim)
                .zip(&candidate.operands)
            {
                if slot.kind == OperandKind::Reg {
                    crate::dsl::register_alloc::named(model, token).map_err(|_| format!(
                        "[lower.{}].fixed_sequence: 寄存器 {token} 必须是固定物理身份，不能包含虚拟绑定", rule.op))?;
                } else if slot.kind == OperandKind::Mem {
                    return Err(format!(
                        "[lower.{}].fixed_sequence: 使用显式固定基址指令表达访存",
                        rule.op
                    ));
                }
            }
        }
    }
    let ordinary_call = matches!(rule.op.as_str(), "Call" | "CallIndirect");
    if ordinary_call && sequence.call.is_some() {
        return Err(format!(
            "[lower.{}].fixed_sequence: 普通调用只消费实际调用点 ABI，不能覆盖 call 契约",
            rule.op
        ));
    }
    if call != (sequence.call.is_some() || ordinary_call) {
        return Err(format!(
            "[lower.{}].fixed_sequence: 包含调用时必须显式声明 call，无调用时省略",
            rule.op
        ));
    }
    Ok(())
}

/// 校验命令与生成器共用模板解析、调用和片段契约，不能让 CLI 接受生成时才失败的声明。
pub(crate) fn validate_fixed_sequences(model: &IsaModel) -> Result<(), String> {
    if !model.lowering.iter().any(|rule| {
        rule.fixed_sequence.is_some() || matches!(rule.op.as_str(), "Call" | "CallIndirect")
    }) {
        return Ok(());
    }
    let infos = super::collect_inst_infos(model)?;
    let references = instruction_references(&infos);
    let ph = super::placeholder::PlaceholderTable::from_model(model)?;
    for rule in model.lowering.iter().filter(|rule| {
        rule.fixed_sequence.is_some() || matches!(rule.op.as_str(), "Call" | "CallIndirect")
    }) {
        let templates =
            resolve_lowering_insts(&rule.insts, &references, lowering_width_hint(rule), &ph)?;
        validate_call_templates(rule, &templates)?;
        validate_fixed_templates(rule, &templates, model)?;
        super::fixed_sequence::lower(rule, model)?;
    }
    Ok(())
}

/// 每条模板至少有一个候选可用，整段模板才可选；候选内部的扩展必须全部启用。
/// 保留这种结构，避免展开候选笛卡尔积导致生成时间与表体积指数增长。
pub(crate) struct TemplateFeatures(Vec<Vec<std::collections::BTreeSet<String>>>);

impl TemplateFeatures {
    fn from_resolved(templates: &[ResolvedTemplate]) -> Self {
        Self(
            templates
                .iter()
                .filter_map(|template| {
                    if template
                        .candidates
                        .iter()
                        .any(|i| i.inst.requires.is_empty())
                    {
                        None
                    } else {
                        Some(
                            template
                                .candidates
                                .iter()
                                .map(|i| i.inst.requires.iter().cloned().collect())
                                .collect(),
                        )
                    }
                })
                .collect(),
        )
    }

    /// 足以证明覆盖才判死规则；复杂合取的隐含关系不展开枚举，宁可漏报。
    /// self 无扩展条件时覆盖所有请求；扩展实现永远不能吃掉基线回退。
    pub(crate) fn subsumes(&self, other: &Self) -> bool {
        self.0.iter().all(|clause| {
            other.0.iter().any(|other_clause| {
                other_clause
                    .iter()
                    .all(|features| clause.iter().any(|required| required.is_subset(features)))
            })
        })
    }

    fn guard(&self) -> TokenStream {
        let clauses = self.0.iter().map(|clause| {
            let candidates = clause.iter().map(|features| {
                quote! { (true #(&& ctx.target_features.contains(#features))*) }
            });
            quote! { (false #(|| #candidates)*) }
        });
        quote! { (true #(&& #clauses)*) }
    }

    fn statics(&self) -> TokenStream {
        let clauses = self.0.iter().map(|clause| {
            let candidates = clause.iter().map(|features| quote! { &[#(#features),*] });
            quote! { crate::machine::pattern::FeatureAlternatives { candidates: &[#(#candidates),*] } }
        });
        quote! { &[#(#clauses),*] }
    }
}

/// 校验器与代码生成器共用候选解析。基线谱无需解析操作数，保留纯语法校验的诊断范围。
pub(crate) fn template_features(
    model: &IsaModel,
    templates: &[String],
    width_hint: Option<u32>,
) -> Result<TemplateFeatures, String> {
    let uses_features = templates.iter().any(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return false;
        }
        let rhs = line.split_once('=').map_or(line, |(_, rhs)| rhs.trim());
        let name = rhs.split_whitespace().next().unwrap_or("");
        model.instructions.iter().any(|i| {
            !i.requires.is_empty() && (i.name == name || i.reference.as_deref() == Some(name))
        })
    });
    if !uses_features {
        return Ok(TemplateFeatures(Vec::new()));
    }
    let infos = super::collect_inst_infos(model)?;
    let refs = instruction_references(&infos);
    let ph = super::placeholder::PlaceholderTable::from_model(model)?;
    let resolved = resolve_lowering_insts(templates, &refs, width_hint, &ph)?;
    Ok(TemplateFeatures::from_resolved(&resolved))
}

pub(crate) fn rewrite_pattern_templates(templates: &[String], vars: &[String]) -> Vec<String> {
    let mut rewritten = templates.to_vec();
    for (index, name) in vars.iter().enumerate() {
        let needle = format!("{{{name}}}");
        let replacement = format!("{{{index}}}");
        for line in &mut rewritten {
            *line = line.replace(&needle, &replacement);
        }
    }
    rewritten
}

fn resolve_lowering_insts<'a, 'm>(
    templates: &'a [String],
    ref_to_infos: &std::collections::HashMap<&str, Vec<&'a InstInfo<'m>>>,
    width_hint: Option<u32>,
    ph: &super::placeholder::PlaceholderTable,
) -> Result<Vec<ResolvedTemplate<'a, 'm>>, String> {
    let mut out = Vec::new();
    for t in templates {
        let trimmed = t.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // `{out} = INST op0, op1` 或 `INST op0, op1`（lhs 仅为文档性语法；
        // 结果 XReg 绑定由占位符注册表 {out}→rd 派生，无需单独消费 lhs）
        let (_lhs, rhs) = match trimmed.split_once('=') {
            Some((l, r)) => (Some(l.trim()), r.trim()),
            None => (None, trimmed),
        };
        let (inst_name, ops) = match rhs.split_once(char::is_whitespace) {
            Some((n, rest)) => (n.trim(), rest.trim()),
            None => (rhs.trim(), ""),
        };
        // 引用名（指令名或别名）→ 候选指令；同名多形状按模板操作数 token 类型消歧
        let cands = ref_to_infos.get(inst_name).ok_or_else(|| {
            format!("lowering 模板引用了未知指令/别名 '{inst_name}'（行: {trimmed}）")
        })?;
        let toks: Vec<&str> = if ops.is_empty() {
            Vec::new()
        } else {
            ops.split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        };
        // token 类型签名（reg/imm/mem/cond/label）
        let tok_kinds: Vec<&str> = toks.iter().map(|op| lowering_token_kind(op, ph)).collect();
        // 先按操作数签名匹配；若多候选再用字面段（模板 vs asm 的内存括号）
        // 过滤——单候选时字面段差异不阻塞（MemRef 槽指令的 asm 无字面 `[`，
        // 但 lowering 模板用 [base+off] 表达）
        let sig_matches: Vec<&InstInfo> = cands
            .iter()
            .copied()
            .filter(|i| {
                let text_ops: Vec<&str> = i
                    .operands
                    .iter()
                    .filter(|(_, _, s, _)| {
                        matches!(
                            s.kind,
                            OperandKind::Reg
                                | OperandKind::Imm
                                | OperandKind::Mem
                                | OperandKind::Cond
                                | OperandKind::Label
                        )
                    })
                    .map(|(_, _, s, _)| match s.kind {
                        OperandKind::Reg => "reg",
                        OperandKind::Mem => "mem",
                        OperandKind::Cond => "cond",
                        OperandKind::Label => "label",
                        _ => "imm",
                    })
                    .collect();
                text_ops.len() == tok_kinds.len()
                    && text_ops.iter().zip(&tok_kinds).all(|(a, b)| {
                        a == b
                            || (*b == "num" && (*a == "imm" || *a == "cond" || *a == "label"))
                            || (*b == "reg" && *a == "reg")
                    })
            })
            .collect();
        let mut matched: Vec<&InstInfo> = if sig_matches.len() <= 1 {
            sig_matches
        } else {
            // 宽度感知：`when = { eq = ["rs1_width", N] }` 规则优先**单类且宽度
            // 匹配**的候选（如 add32 的 gpr32 槽）；**多类（多态）槽保持声明序**
            // ——否则同助记符合并后（mov 式分发）会把 mov {out}, {0} 从
            // MOV_R_RM（operands[0]=dest）重排到 MOV_RM_R（operands[0]=src），
            // 翻转 lowering 的操作数绑定。
            let mut m = sig_matches;
            if let Some(w) = width_hint {
                // 宽度匹配：源/InOut Reg 槽必须恰为 w；Out（结果）Reg 槽——
                // 宽 > w 时若有 Reg 源槽则豁免（movzx dest 恒 64 位，扩展指令
                // 按源槽选变体）；无 Reg 源槽（Load 等 mem 源）则结果宽度决定
                // 指令宽度（64 位 load ≠ 32 位规则判 wrong）。
                let wrong_width = |i: &&InstInfo| {
                    let has_reg_src = i.operands.iter().any(|(_, _, s, role)| {
                        *role != OperandRole::Out && s.kind == OperandKind::Reg
                    });
                    i.operands.iter().any(|(_, _, s, role)| {
                        s.kind == OperandKind::Reg
                            && s.classes()
                                .map(|cs| {
                                    cs.len() == 1 && {
                                        let cw = cs[0].bits();
                                        if *role == OperandRole::Out {
                                            // Out：宽 < w 必错；宽 > w 且无 Reg 源
                                            //（Load）也错；有 Reg 源（movzx）豁免
                                            cw < w as u16 || (cw > w as u16 && !has_reg_src)
                                        } else {
                                            cw != w as u16
                                        }
                                    }
                                })
                                .unwrap_or(false)
                    })
                };
                m.sort_by_key(wrong_width);
            }
            m
        };
        // 多候选：字面段一致性过滤（模板含内存括号 ↔ asm 含内存括号）
        if matched.len() > 1 {
            let tpl_has_mem = rhs.contains('[') || rhs.contains('(');
            matched.retain(|i| {
                let asm_stripped = strip_placeholder_decls(&i.inst.asm);
                let asm_has_mem = asm_stripped.contains('[') || asm_stripped.contains('(');
                tpl_has_mem == asm_has_mem
            });
        }
        if matched.is_empty() {
            return Err(format!(
                "lowering 模板 '{trimmed}' 无法匹配指令/别名 '{inst_name}' 的任一形状（操作数签名不符）"
            ));
        }
        // 多态名字只表示语义族，不能把不同宽度/角色布局视为运行时替代品。
        // 保留既有形状裁决的第一项，再只允许与它使用相同寄存器槽契约的候选。
        // 例如源在前/目的在后的 mov 形式不能因为缺扩展而翻转模板的值绑定。
        let first = matched[0];
        matched.retain(|candidate| {
            candidate.inst.data_width == first.inst.data_width
                && candidate
                    .operands
                    .iter()
                    .zip(&first.operands)
                    .all(|(a, b)| {
                        a.3 == b.3 && a.2.kind == b.2.kind && a.2.classes() == b.2.classes()
                    })
        });
        // 首个基线候选之后永远不会被选中，避免扩大生成物和错误面。
        if let Some(baseline) = matched.iter().position(|i| i.inst.requires.is_empty()) {
            matched.truncate(baseline + 1);
        }
        out.push(ResolvedTemplate {
            text: trimmed,
            name: inst_name,
            operands: ops,
            candidates: matched,
        });
    }
    Ok(out)
}

fn gen_lowering_insts(
    templates: &[String],
    infos: &[InstInfo],
    refs: &std::collections::HashMap<&str, Vec<&InstInfo>>,
    width_hint: Option<u32>,
    ph: &super::placeholder::PlaceholderTable,
    model: &IsaModel,
) -> Result<Vec<TokenStream>, String> {
    let resolved = resolve_lowering_insts(templates, refs, width_hint, ph)?;
    gen_resolved_lowering(&resolved, infos, ph, model)
}

fn gen_resolved_lowering(
    resolved: &[ResolvedTemplate],
    infos: &[InstInfo],
    ph: &super::placeholder::PlaceholderTable,
    model: &IsaModel,
) -> Result<Vec<TokenStream>, String> {
    resolved.iter().map(|template| {
        let name = template.name;
        let missing = quote! {
            return Err(crate::prelude::IrError::capability(
                "SPEC_LOWERING_RULE_MISSING",
                format!("DSL lowering: {} has no instruction with available target features", #name),
            ));
        };
        let mut choices = Vec::new();
        for info in &template.candidates {
            let body = gen_template_candidate(template, infos, info, ph, model)?;
            let features = &info.inst.requires;
            let guard = (!features.is_empty())
                .then(|| quote! { true #(&& ctx.target_features.contains(#features))* });
            choices.push((guard, quote! { #(#body)* }));
        }
        Ok(ordered_choice(choices, missing))
    }).collect()
}

fn gen_template_candidate(
    template: &ResolvedTemplate,
    infos: &[InstInfo],
    info: &InstInfo,
    ph: &super::placeholder::PlaceholderTable,
    model: &IsaModel,
) -> Result<Vec<TokenStream>, String> {
    let trimmed = template.text;
    let inst_name = template.name;
    let ops = template.operands;
    let mut out = Vec::new();
    let vn = &info.vn;
    // 操作数符号 → (ctor 表达式, map_reg_field 的 XReg 表达式)
    // ctor 从槽的声明集合选合法占位；XReg 经旁表交给分配器，回填时解析完整物理身份。
    let mut bindings: Vec<(String, TokenStream, TokenStream)> = Vec::new();
    // 内存操作数的虚拟寄存器绑定：(字段名, base_xreg, index_xreg)。
    let mut mem_bindings: Vec<(String, Option<TokenStream>, Option<TokenStream>)> = Vec::new();
    if !ops.is_empty() {
        for (i, op) in ops.split(',').map(|s| s.trim()).enumerate() {
            if op.is_empty() {
                continue;
            }
            let fid = info
                .operands
                .get(i)
                .map(|(_, fid, _, _)| fid.clone())
                .ok_or_else(|| {
                    format!(
                        "lowering 模板操作数 {i} 超出指令 {inst_name} 的操作数（行: {trimmed}）"
                    )
                })?;
            let slot = &info.operands[i].2;
            // `[{n}]` 纯基址写法 → 剥括号按 {n} 处理（内存指令的基址槽是 reg；
            // 带偏移/复杂表达式保留给 MemRef 槽）
            let op = if let Some(v) = op.strip_circumfix('[', ']')
                && !v.contains(['+', '-', '(', ')'])
            {
                v
            } else {
                op
            };
            // 占位符（注册表/谱内表达式/`{N}`/`{gN}`）：ctor 与 xreg 由表达式引擎派生。
            let (ctor_expr, xreg_expr) = if super::placeholder::kind_matches(ph, op, slot.kind) {
                let ctor = super::placeholder::ctor_for(ph, op, slot).ok_or_else(|| {
                    format!("lowering 模板占位符 '{op}' 无法解析（行: {trimmed}）")
                })?;
                let xreg = super::placeholder::xreg_for(ph, op);
                (ctor, xreg)
            } else {
                // 字面量 fallback（非占位符 token）：
                // 条件码/物理寄存器/MemRef/立即数——按槽类型解析。
                match slot.kind {
                    OperandKind::Cond => {
                        // v21 W6+：条件码字面量。**推荐写 IR 条件枚举**
                        //（`IntCC::Sle` / `FloatCC::Oeq` / `FlagCC::O`——读谱不用查表）；
                        // 也接受**裸机器码**（老谱沿用），按槽的银行折成 IR 条件。
                        if let Some((en, var)) = op.split_once("::") {
                            let (en_id, var_id) = (format_ident!("{en}"), format_ident!("{var}"));
                            // `FlagCC` 是**本 ISA 生成的本地枚举**（不在 forge-ir 里），
                            // 其余条件枚举（`IntCC`/`FloatCC`）才是 forge-ir 的。
                            let path = if en == "FlagCC" {
                                quote! { FlagCC::#var_id }
                            } else {
                                quote! { forge_ir::#en_id::#var_id }
                            };
                            (path, quote! { 0u32 })
                        } else {
                            let v: u8 = op.parse().map_err(|_| {
                                    format!(
                                        "lowering 模板条件码 '{op}' 无法解析（写 IR 条件枚举或裸机器码）"
                                    )
                                })?;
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
                            (
                                quote! {
                                    match #fold(#v) {
                                        Some(c) => c,
                                        None => {
                                            return Err(crate::prelude::IrError::Internal(
                                                format!(
                                                    "模板里的条件码 {} 没有对应的 IR 条件（槽类型 = {}）",
                                                    #v,
                                                    stringify!(#ty)
                                                ),
                                            ));
                                        }
                                    }
                                },
                                quote! { 0u32 },
                            )
                        }
                    }
                    OperandKind::Reg => {
                        // 物理寄存器名（RAX 等）→ Reg 枚举（类型化字段直接写入）
                        let reg = format_ident!("{op}");
                        (quote! { Reg::#reg }, quote! { 0u32 })
                    }
                    OperandKind::Mem => {
                        // 内存操作数：支持 `[base + index*scale + disp]`，其中 base/index
                        // 既可以是物理寄存器/帧占位符，也可以是虚拟寄存器 `{N}`（交分配器回填）。
                        let m = parse_mem_template_vreg(op, "lowering 模板", slot, ph)?;
                        if m.base_xreg.is_some() || m.index_xreg.is_some() {
                            mem_bindings.push((fid.to_string(), m.base_xreg, m.index_xreg));
                        }
                        (m.expr, quote! { 0u32 })
                    }
                    OperandKind::Imm | OperandKind::Label => {
                        let v: i64 = parse_i64_lit(op)
                            .map_err(|_| format!("lowering 模板立即数 '{op}' 无法解析"))?;
                        (quote! { #v }, quote! { 0u32 })
                    }
                    OperandKind::Bits => {
                        // 命名位集合：模板里写死的是**名字串**（如 `iorw`），按表折算成位或。
                        let mut v: i64 = 0;
                        let mut rest = op;
                        'outer: while !rest.is_empty() {
                            for (n, b) in &slot.table_entries {
                                if let Some(r) = rest.strip_prefix(n.as_str()) {
                                    v |= *b as i64;
                                    rest = r;
                                    continue 'outer;
                                }
                            }
                            return Err(format!(
                                "lowering 模板位集合 '{op}' 里 '{rest}' 不是表里的名字"
                            ));
                        }
                        (quote! { #v }, quote! { 0u32 })
                    }
                }
            };
            bindings.push((fid.to_string(), ctor_expr, xreg_expr));
        }
    }
    // 地址加法的立即数范围来自谱；大帧的 Alloca/StackAddr 也须在
    // 寄存器分配之前展开，不能把完整帧坐标直接交给编码器。
    if let Some(expanded) = super::frame_address::lower_add(model, infos, info, &bindings) {
        out.push(expanded);
        return Ok(out);
    }
    // 构造 Inst 变体（符号 Reg 字段取合法占位；物理寄存器/imm 使用模板指定值）。
    let fields: Vec<TokenStream> = info
        .operands
        .iter()
        .map(|(_, fid, slot, _)| {
            let fid_ident = format_ident!("{fid}");
            let expr = bindings
                .iter()
                .find(|(f, _, _)| f == &fid.to_string())
                .map(|(_, e, _)| e.clone())
                .unwrap_or_else(|| field_ctor_expr(slot, quote! { 0u32 }));
            quote! { #fid_ident: #expr }
        })
        .collect();
    let ctor = if info.operands.is_empty() {
        quote! { Inst::#vn }
    } else {
        quote! { Inst::#vn { #(#fields),* } }
    };
    out.push(quote! {
        let __idx = __pack.push_inst(#ctor);
    }); // map_reg_field：Reg 操作数（跳过 Mem 基址等非 Reg 字段；与 v11 一致，
    // 仅 Reg 槽参与 regalloc 映射）
    let mut reg_field_i = 0usize;
    for (_, fid, slot, role) in info.operands.iter() {
        if slot.kind != OperandKind::Reg {
            continue;
        }
        let is_def = matches!(role, OperandRole::Out | OperandRole::InOut);
        let xreg_expr = bindings
            .iter()
            .find(|(f, _, _)| f == &fid.to_string())
            .map(|(_, _, x)| x.clone())
            .unwrap_or_else(|| quote! { 0u32 });
        // 物理寄存器占位（xreg_expr = 0u32 字面量）不参与 map_reg_field，
        // 但 field 序号仍递增（set_reg_field 按 Inst 的 Reg 字段序列
        // 计数，含物理寄存器——与 v11 一致，否则后续操作数错位）。
        if xreg_expr.to_string() != "0u32" {
            out.push(quote! {
                __pack.map_reg_field(#xreg_expr, __idx, #reg_field_i as u8, #is_def);
            });
        }
        reg_field_i += 1;
    }
    // MemRef 的 (base, index) 子槽紧接在普通 Reg 字段之后，与 `machine.rs` 同序映射。
    for (_, fid, slot, _) in info.operands.iter() {
        if slot.kind != OperandKind::Mem {
            continue;
        }
        if let Some((_, bx, ix)) = mem_bindings.iter().find(|(f, _, _)| f == &fid.to_string()) {
            if let Some(bx_expr) = bx {
                out.push(quote! {
                    __pack.map_reg_field(#bx_expr, __idx, #reg_field_i as u8, false);
                });
            }
            if let Some(ix_expr) = ix {
                let index_field_i = reg_field_i + 1;
                out.push(quote! {
                    __pack.map_reg_field(#ix_expr, __idx, #index_field_i as u8, false);
                });
            }
        }
        reg_field_i += 2;
    }
    Ok(out)
}

#[cfg(test)]
mod choice_tests {
    use super::*;

    /// 宽规则组仍是一层 match；无条件规则切断后续条件，也覆盖默认错误。
    #[test]
    fn ordered_rules_stay_flat_and_stop_at_the_first_default() {
        let mut choices: Vec<_> = (0..256usize)
            .map(|i| (Some(quote! { predicate(#i) }), quote! { #i }))
            .collect();
        choices.push((None, quote! { baseline }));
        choices.push((
            Some(quote! { unreachable_guard }),
            quote! { unreachable_body },
        ));
        let code = ordered_choice(choices, quote! { missing });
        let syntax: syn::ExprMatch = syn::parse2(code).unwrap();
        assert_eq!(syntax.arms.len(), 257);
        for (n, arm) in syntax.arms[..256].iter().enumerate() {
            let pattern = &arm.pat;
            assert_eq!(
                quote!(#pattern).to_string(),
                quote!(() if predicate(#n)).to_string()
            );
        }
        let last = &syntax.arms[256];
        assert!(matches!(last.pat, syn::Pat::Wild(_)));
        let body = &last.body;
        assert_eq!(quote!(#body).to_string(), quote!({ baseline }).to_string());
    }
}
