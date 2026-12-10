//! 常量与操作数字面量文本。

use crate::typefmt::{NameResolver, fmt_llvm_type, size_bytes_or_zero};
use forge_ir::entity::{TypeId, Value};
use forge_ir::ir::dfg::ValueDef;
use forge_ir::ir::function::{Function, Module};
use forge_ir::ir::immediate::Immediate;
use forge_ir::ir::opcode::Opcode;
use forge_ir::ir::types::{FloatFmt, TypeEntry, TypeStore};
use forge_ir::util::imm_str::ImmStr;
use std::fmt;

pub(crate) fn fmt_phi_value(
    f: &mut fmt::Formatter<'_>,
    func: &Function,
    store: &TypeStore,
    names: &NameResolver,
    v: Option<Value>,
) -> fmt::Result {
    let Some(v) = v else {
        return write!(f, "undef");
    };
    let Some(def) = func.dfg.value_def(v) else {
        return write!(f, "%{}", names.value(v));
    };
    let forge_ir::ValueDef::Inst(inst, _) = def else {
        return write!(f, "%{}", names.value(v));
    };
    let Some(inst_data) = func.dfg.inst_data_opt(*inst) else {
        return write!(f, "%{}", names.value(v));
    };
    match inst_data.opcode {
        forge_ir::Opcode::Iconst => {
            if let Some(forge_ir::Immediate::Const(cid)) = inst_data.immediates.first()
                && let Some(v) = func.constants.bits(*cid)
            {
                write!(f, "{}", fmt_int_const(v.bits as i128, v.width))
            } else {
                write!(f, "undef")
            }
        }
        forge_ir::Opcode::Fconst => {
            if let Some(forge_ir::Immediate::Const(cid)) = inst_data.immediates.first()
                && let Some(bv) = func.constants.bits(*cid)
            {
                // 位宽：优先看**值类型**（16 位的 half 与 bf16 只能靠类型区分），
                // 类型不可用时用常量池记录的宽度兜底。
                // 历史实现恒按 `f64::from_bits` 还原 → f32 常量（如 1.5，
                // 位模式 0x3FC0_0000）作为 phi 入边被打印成反规格化 f64
                // 的错误十进制值（2026-09-14 审计发现）。
                // LLVM 文本浮点常量一律用位精确 hex 形态（与 `value_as_literal`
                // 的 Fconst 分支同源）：十进制整数形态（如 `1`）不是 `double`
                // 的合法字面量，clang 报 "integer constant must have integer type"。
                let ty = func.dfg.value_type(v);
                match ty.and_then(|ty| store.entry_opt(ty)) {
                    Some(forge_ir::ir::types::TypeEntry::Float { fmt: FloatFmt::F16 }) => {
                        write!(f, "0xH{:04x}", bv.bits as u16)
                    }
                    Some(forge_ir::ir::types::TypeEntry::Float {
                        fmt: FloatFmt::BF16,
                    }) => write!(f, "0xR{:04x}", bv.bits as u16),
                    Some(forge_ir::ir::types::TypeEntry::Float { fmt: FloatFmt::F32 }) => {
                        write!(f, "0x{:08x}", bv.bits as u32)
                    }
                    _ => write!(f, "0x{:016x}", bv.bits),
                }
            } else {
                write!(f, "undef")
            }
        }
        forge_ir::Opcode::Undef => write!(f, "undef"),
        forge_ir::Opcode::Poison => write!(f, "poison"),
        _ => write!(f, "%{}", names.value(v)),
    }
}

/// global 初始值字节 → 文本（按类型：i32/i64/f32/f64；其余回退 hex）。
/// 浮点字面量文本：**保证带小数点或指数**（Rust 的 `{}` 对 `4.0` 打 `"4"`，回读会被
/// 当成整数字面量 ⇒ 聚合子元素类型漂移 `float` → `i32`，实测 `unnamed.ll` 漂移）；
/// 非有限值给 hex 位模式（`nan`/`inf` 关键字无法还原 payload）。
fn fmt_f32_literal(v: f32) -> String {
    if !v.is_finite() {
        return format!("0x{:08x}", v.to_bits());
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

/// 见 [`fmt_f32_literal`]。
fn fmt_f64_literal(v: f64) -> String {
    if !v.is_finite() {
        return format!("0x{:016x}", v.to_bits());
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

/// 整数常量的**文本字面量**：按有符号补码打印（LLVM 文本约定：`i64 -1`）。
///
/// IR 里整数是"低 N 位有效的**无符号位图**"（`ConstantPool::insert_int` 现在按位宽
/// 规范化：`-1` 在 `i64` 里存成 `0xFFFF_FFFF_FFFF_FFFF`），而 LLVM 文本用**有符号**
/// 字面量表达同一个位图（`i64 -1` ≡ `i64 18446744073709551615`）。打印机必须挑
/// **能被自己的解析器精确读回**的那一种：解析侧无符号巨数走 `i64` 字面量通道，
/// `big_as_i64` 会把它钳成 `i64::MAX`（实测 `flags.ll`/`getelementptr.ll`/
/// `amdgcn-unreachable.ll` 的 `i64 -1`/`i64 -91` 因此打印→解析→打印漂移）。
///
/// 口径：
/// - `i1`（bool）恒为 `0`/`1`（LLVM 也写 `true`，但本打印器统一用数字）；
/// - `bits >= 128` 时值本身已是 i128 有符号形态（`mask_to_bits` 在该区间不掩码），原样打印；
/// - 其余：**最高位是符号位**，置位就回绕成负值（`i3` 的 `7` → `-1`，与解析侧
///   `insert_int(-1, 3)` → `7` 互逆）。
fn fmt_int_const(value: i128, bits: u32) -> String {
    if bits <= 1 || bits >= 128 {
        return value.to_string();
    }
    let sign_bit = 1i128 << (bits - 1);
    if value >= 0 && value & sign_bit != 0 {
        // 补码回绕：`bits < 128` 时 `1 << bits` 在 i128 内安全
        (value - (1i128 << bits)).to_string()
    } else {
        value.to_string()
    }
}

/// 聚合标量元素文本（`i32 1` / `double 2`；按元素类型格式化）。
pub(crate) fn fmt_agg_scalar(
    store: &TypeStore,
    pool: &forge_ir::ir::constant::ConstantPool,
    ety: TypeId,
    cid: forge_ir::ConstId,
) -> String {
    // **按元素类型分派**：合并后的位值通道不记"整数/浮点"，区分只能靠元素类型。
    // 位宽也优先取元素类型的（池条目可能来自别处，如 `zeroinitializer` 展开出的 0
    // 记在 i8 上，照池宽度打印会让文本与聚合类型不一致 ⇒ 往返漂移，实测 unnamed.ll）。
    let Some(bv) = pool.bits(cid) else {
        return format!("{} undef", fmt_llvm_type(store, ety));
    };
    match store.entry_opt(ety) {
        Some(forge_ir::ir::types::TypeEntry::Float { fmt }) => match *fmt {
            FloatFmt::F16 => format!("half 0xH{:04x}", bv.bits as u16),
            FloatFmt::F32 => format!("float {}", fmt_f32_literal(f32::from_bits(bv.bits as u32))),
            FloatFmt::F64 => format!("double {}", fmt_f64_literal(f64::from_bits(bv.bits as u64))),
            other => format!("f{} 0x{:x}", other.total_bits(), bv.bits),
        },
        Some(forge_ir::ir::types::TypeEntry::Int { bits }) => {
            format!("i{bits} {}", fmt_int_const(bv.bits as i128, *bits))
        }
        _ => format!("i{} {}", bv.width, fmt_int_const(bv.bits as i128, bv.width)),
    }
}

/// 聚合常量池还原为 LLVM 聚合字面量文本（3.1：`[i32 1, i32 2]` / `{ i32 1, i64 2 }` 递归）。
pub(crate) fn fmt_agg_const(
    store: &TypeStore,
    pool: &forge_ir::ir::constant::ConstantPool,
    id: forge_ir::ConstId,
) -> String {
    let agg = match pool.agg(id) {
        Some(a) => a,
        None => return "<agg?>".to_string(),
    };
    let inner: Vec<String> = agg
        .children
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let ety = store
                .aggregate_elem_type(agg.ty, i as u32)
                .unwrap_or(forge_ir::TypeId::I32);
            // 子句柄可能是标量（Bits/Big）或嵌套聚合（Agg）——按 tag 自行分派。
            match pool.get(*c) {
                Some(forge_ir::ir::constant::ConstEntry::Agg(_)) => format!(
                    "{} {}",
                    fmt_llvm_type(store, ety),
                    fmt_agg_const(store, pool, *c)
                ),
                _ => fmt_agg_scalar(store, pool, ety, *c),
            }
        })
        .collect();
    match store.entry_opt(agg.ty) {
        Some(forge_ir::ir::types::TypeEntry::Struct { is_packed, .. }) if *is_packed => {
            format!("<{{ {} }}>", inner.join(", "))
        }
        Some(forge_ir::ir::types::TypeEntry::Struct { .. }) => {
            format!("{{ {} }}", inner.join(", "))
        }
        _ => format!("[{}]", inner.join(", ")),
    }
}

/// 按元素类型+端序把单个 lane 的字节格式化为文本（vconst lane 输出）。
pub(crate) fn fmt_vconst_lane(
    store: &TypeStore,
    elem: TypeId,
    chunk: &[u8],
    endian: forge_ir::Endianness,
) -> String {
    let le: Vec<u8> = match endian {
        forge_ir::Endianness::Little => chunk.to_vec(),
        forge_ir::Endianness::Big => chunk.iter().rev().copied().collect(),
    };
    let i16v = |b: &[u8]| i16::from_le_bytes([b[0], b[1]]);
    let i32v = |b: &[u8]| i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let i64v = |b: &[u8]| i64::from_le_bytes(b.try_into().unwrap_or([0; 8]));
    match store.entry_opt(elem) {
        Some(TypeEntry::Pointer { .. }) => dashu::Natural::from_le_bytes(&le).to_string(),
        Some(TypeEntry::Int { bits: 8 }) => format!("{}", i8::from_le_bytes([le[0]])),
        Some(TypeEntry::Int { bits: 16 }) if le.len() >= 2 => format!("{}", i16v(&le)),
        Some(TypeEntry::Int { bits: 32 }) if le.len() >= 4 => format!("{}", i32v(&le)),
        Some(TypeEntry::Int { bits: 64 }) if le.len() >= 8 => format!("{}", i64v(&le)),
        // 任意位宽整数 lane（i1/i7/i13...——mask 常量 `<4 x i1>` 等;
        // 第二十九轮:原兜底 "0" 丢失 true lane 位模式,roundtrip 不等）
        Some(TypeEntry::Int { .. }) => dashu::Natural::from_le_bytes(&le).to_string(),
        Some(TypeEntry::Float { fmt: FloatFmt::F32 }) if le.len() >= 4 => {
            let f = f32::from_le_bytes([le[0], le[1], le[2], le[3]]);
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{f:.1}") // 整数值浮点带小数点（LLVM 浮点字面量风格）
            } else {
                format!("{f}")
            }
        }
        Some(TypeEntry::Float { fmt: FloatFmt::F64 }) if le.len() >= 8 => {
            let f = f64::from_le_bytes(le[..8].try_into().unwrap_or([0; 8]));
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{f:.1}")
            } else {
                format!("{f}")
            }
        }
        _ => "0".to_string(),
    }
}

/// 若 Value 由常量/undef/poison 指令定义，返回 LLVM 字面量文本
/// （`i32 42`/`undef`/`poison`）；否则 None（正常值，用 %name）。
/// display 遍历指令时跳过这些"值定义"指令行，使用处内联。
pub(crate) fn value_as_literal(
    func: &Function,
    store: &TypeStore,
    module: Option<&Module>,
    v: Value,
) -> Option<ImmStr> {
    let def = func.dfg.value_data_opt(v)?.def;
    // 聚合常量值：字面量文本带类型前缀（`{i32, i32} {i32 7, i32 9}`——
    // store/ret/call 实参均要求 `<ty> <val>`）
    if let ValueDef::AggConst(agg_id) = def {
        let ty = func.dfg.value_data_opt(v)?.ty;
        return Some(forge_ir::ImmStr::from(format!(
            "{} {}",
            fmt_llvm_type(store, ty),
            fmt_agg_const(store, &func.constants, agg_id)
        )));
    }
    let ValueDef::Inst(inst, _) = def else {
        return None;
    };
    let inst_data = func.dfg.inst_data_opt(inst)?;
    match inst_data.opcode {
        Opcode::Iconst => {
            let Immediate::Const(cid) = inst_data.immediates.first().copied()? else {
                return None;
            };
            let bv = func.constants.bits(cid)?;
            let (val, bits) = (bv.bits, bv.width);
            let vty = func.dfg.value_data_opt(v)?.ty;
            // 向量类型的常量（向量 GEP 求值宽松 0——第二十九轮:原输出
            // `i{bits}` 类型漂移为标量,reparse 后类型不等）
            if matches!(
                store.entry_opt(vty),
                Some(forge_ir::ir::types::TypeEntry::Vector { .. })
                    | Some(forge_ir::ir::types::TypeEntry::ScalableVector { .. })
            ) {
                return Some(ImmStr::from(format!(
                    "{} zeroinitializer",
                    fmt_llvm_type(store, vty)
                )));
            }
            // ptr 类型的常量：零 → `ptr null`；非零 → `ptr {val}`（LLVM 15+
            // opaque ptr 常量语法——第二十九轮:原输出 `i64 {val}` 丢 PTR 类型,
            // GEP 表达式求值结果 roundtrip 后变 I64）；addrspace(N) 保留
            if let Some(forge_ir::ir::types::TypeEntry::Pointer { addr_space }) =
                store.entry_opt(vty)
            {
                let pfx = if *addr_space == 0 {
                    "ptr".to_string()
                } else {
                    format!("ptr addrspace({addr_space})")
                };
                if val == 0 {
                    return Some(ImmStr::from(format!("{pfx} null")));
                }
                // 非零指针偏移同样按有符号补码打印（`ptr -13`）：位图是 64 位无符号，
                // 解析侧 `big_as_i64` 读不了 > i64::MAX 的十进制巨数（会钳成 i64::MAX）。
                return Some(ImmStr::from(format!(
                    "{pfx} {}",
                    fmt_int_const(val as i128, bits)
                )));
            }
            Some(ImmStr::from(format!(
                "i{} {}",
                bits,
                fmt_int_const(val as i128, bits)
            )))
        }
        Opcode::Fconst => {
            let Immediate::Const(cid) = inst_data.immediates.first().copied()? else {
                return None;
            };
            let bits = func.constants.bits(cid)?.bits as u64;
            // LLVM 标准浮点 hex 形式（位精确，round-trip 无损）：
            // f32 → `0x3FC00000`（8 位 hex）、f64 → `0x3FF8000000000000`（16 位 hex）、
            // half → `0xH...`、bfloat → `0xR...`（第二十九轮）
            let ty = func.dfg.value_type(v)?;
            let hex = match store.get(ty) {
                forge_ir::ir::types::TypeEntry::Float { fmt: FloatFmt::F16 } => {
                    format!("0xH{:04x}", bits as u16)
                }
                forge_ir::ir::types::TypeEntry::Float {
                    fmt: FloatFmt::BF16,
                } => format!("0xR{:04x}", bits as u16),
                forge_ir::ir::types::TypeEntry::Float { fmt: FloatFmt::F32 } => {
                    format!("0x{:08x}", bits as u32)
                }
                _ => format!("0x{bits:016x}"),
            };
            Some(ImmStr::from(format!(
                "{} {}",
                fmt_llvm_type(store, ty),
                hex
            )))
        }
        // undef/poison 作为带类型操作数（LLVM：`add i32 undef, i32 %a`）
        Opcode::Undef | Opcode::Poison => {
            let word = if inst_data.opcode == Opcode::Undef {
                "undef"
            } else {
                "poison"
            };
            match func.dfg.value_type(v) {
                Some(ty) => Some(ImmStr::from(format!("{} {word}", fmt_llvm_type(store, ty)))),
                None => Some(ImmStr::from_static(word)),
            }
        }
        // 全局变量直接引用：`ptr @g`（LLVM 标准；模块内查全局名）
        Opcode::GlobalAddr => {
            // 函数地址引用（String 编码——第三十一轮）
            if let Some(Immediate::String(sid)) = inst_data.immediates.first() {
                return Some(ImmStr::from(format!("ptr @{}", store.lookup_str(*sid))));
            }
            let Immediate::Global(gid) = inst_data.immediates.first().copied()? else {
                return None;
            };
            // 全局名优先;函数引用(GlobalAddr 编码 FuncRef——间接调用场景)
            // 回退查函数(第二十九轮);未注册(GlobalId 0 占位)输出 @undef
            let name = module
                .and_then(|m| m.get_global(gid))
                .map(|g| g.name.to_string())
                .or_else(|| {
                    // u32::MAX 是未注册哨兵,跳过函数回退(第三十一轮)
                    if gid.index() == u32::MAX {
                        None
                    } else {
                        module.map(|m| {
                            m.get_function(forge_ir::FuncRef::new(gid.index()))
                                .name
                                .to_string()
                        })
                    }
                })
                .unwrap_or_else(|| "undef".to_string());
            Some(ImmStr::from(format!("ptr @{name}")))
        }
        // 小端向量常量：`<4 x float> <1.5, 2.5, -3.5, 4.25>`（LLVM 标准字面量）
        Opcode::Vconst => {
            let Immediate::Const(cid) = inst_data.immediates.first().copied()? else {
                return None;
            };
            if func.constants.vector_endian(cid) != Some(forge_ir::Endianness::Little) {
                return None; // 大端走 vconst 扩展指令行
            }
            let data = func.constants.vector(cid)?;
            let ty = func.dfg.value_type(v)?;
            let store_ref = store;
            let &forge_ir::ir::types::TypeEntry::Vector { elem, len } = store_ref.get(ty) else {
                return None;
            };
            // vector of ptr:数字 lane 无法表达——全零内联为 zeroinitializer,
            // 非全零不内联（走指令行 vconst 扩展;第二十九轮）
            if matches!(
                store_ref.get(elem),
                forge_ir::ir::types::TypeEntry::Pointer { .. }
            ) {
                if data.iter().all(|&b| b == 0) {
                    return Some(ImmStr::from(format!(
                        "{} zeroinitializer",
                        store_ref.fmt_type(ty)
                    )));
                }
                return None;
            }
            let lane_size = size_bytes_or_zero(store_ref, elem) as usize;
            if lane_size == 0 || data.len() < len as usize * lane_size {
                return None;
            }
            let mut text = String::from(" ");
            text.push_str(&fmt_llvm_type(store_ref, ty));
            text.push_str(" <");
            for i in 0..len as usize {
                if i > 0 {
                    text.push_str(", ");
                }
                let chunk = &data[i * lane_size..(i + 1) * lane_size];
                text.push_str(&fmt_vconst_lane(
                    store_ref,
                    elem,
                    chunk,
                    forge_ir::Endianness::Little,
                ));
            }
            text.push('>');
            Some(ImmStr::from(text))
        }
        _ => None,
    }
}
