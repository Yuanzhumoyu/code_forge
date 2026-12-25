use super::*;

/// 前缀扫描条目的字节匹配条件（`__b` = 当前字节）——扫描循环与 REX2 归一化前置步
/// 共用一份（`0xD5` 也必须被"这就是个前缀"的判定覆盖，两侧不能各判一套）。
pub(super) fn scan_guard_ts(i: usize, e: &PrefixScanEntry) -> Result<TokenStream, String> {
    let (lo, hi) = e
        .bounds()
        .map_err(|e| format!("[conventions.prefix_scan][{i}]: {e}"))?;
    Ok(quote! { (#lo..=#hi).contains(&__b) })
}

/// 生成变长解码的前缀扫描循环：每条目一个 `else if`，效果集驱动
/// `__opsize`/前缀标志/REX 位/地址尺寸覆盖标志。非 x86 ISA 声明空表 → 立即 break。
pub(super) fn gen_prefix_scan_loop(model: &IsaModel) -> Result<TokenStream, String> {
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
pub(super) fn gen_rex2_normalize(model: &IsaModel) -> Result<TokenStream, String> {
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
pub(super) fn mem_force_disp(model: &IsaModel, info: &InstInfo) -> Result<Vec<u8>, String> {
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
pub(super) fn gen_mem_modrm(
    disp: &TokenStream,
    force_toks: &[TokenStream],
    abs: &TokenStream,
) -> TokenStream {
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
pub(super) fn gen_mem_decode(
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
pub(super) fn memory_immediate(width: usize, endian: Endian) -> TokenStream {
    let raw = imm_read_ts(0, width, endian);
    quote! { {
        // SIB／位移长度是动态的；尾部不足只拒绝当前候选，不能越界读取。
        let bytes = bytes.get(__o2..__o2.checked_add(#width)?)?;
        let __o = 0usize;
        #raw
    } }
}

pub(super) fn imm_read_ts(start: usize, bytes: usize, endian: Endian) -> TokenStream {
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
    use super::super::decode::{
        DecTrieNode, build_dec_trie, check_dec_trie_overlaps, emit_dec_trie,
    };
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
