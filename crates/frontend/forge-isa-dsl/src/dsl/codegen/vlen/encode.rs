use super::helpers::*;
use super::*;

/// 变长 encode：字节流（prefix → REX → escape → opcode → ModRM → imm）。
/// `pub(crate)`：由 `codegen::generate()` 按 `variable_length` 分派调用。
pub(crate) fn gen_vlen_encode(infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
    let sequence_encoding = super::super::fixed_sequence::encoding(infos, model);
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
