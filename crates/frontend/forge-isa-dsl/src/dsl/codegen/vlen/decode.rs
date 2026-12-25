use super::helpers::*;
use super::*;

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
pub(super) struct DecTrieNode {
    pub(super) arms: Vec<TokenStream>,
    pub(super) edges: Vec<(u8, u8, usize)>,
}

pub(super) fn build_dec_trie(groups: &[(Vec<(u8, u8)>, TokenStream)]) -> Vec<DecTrieNode> {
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
pub(super) fn check_dec_trie_overlaps(nodes: &[DecTrieNode]) -> Result<(), String> {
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
pub(super) fn emit_dec_trie(nodes: &[DecTrieNode], idx: usize, off: usize) -> TokenStream {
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
