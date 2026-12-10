//! 值/块名称消歧与 LLVM 类型文本。

use forge_ir::entity::map::SecondaryMap;
use forge_ir::entity::{Block, TypeId, Value};
use forge_ir::ir::function::Function;
use forge_ir::ir::types::{FloatFmt, TypeEntry, TypeStore};
use forge_ir::util::imm_str::ImmStr;
use std::collections::HashSet;

/// 预计算函数内所有值/块的最终显示名（含 `%` 前缀），保证 SSA 唯一：
/// 绑定名作基础名、无名自动 `v{index}`/`b{index}`；同名冲突追加 `_1`/`_2` 后缀。
/// 值命名空间与块命名空间分开（LLVM 中 label 与 SSA 值可同名）。
pub(crate) struct NameResolver {
    values: SecondaryMap<Value, ImmStr>,
    blocks: SecondaryMap<Block, ImmStr>,
}

fn disambiguate(base: ImmStr, used: &mut HashSet<ImmStr>) -> ImmStr {
    let mut name = base.clone(); // O(1)：Inline memcpy / Static 指针 / Arc refcount
    let mut n = 1;
    while !used.insert(name.clone()) {
        name = ImmStr::from(format!("{}_{}", base, n));
        n += 1;
    }
    name
}

impl NameResolver {
    pub(crate) fn new(func: &Function, store: &TypeStore) -> Self {
        let mut used_values: HashSet<ImmStr> = HashSet::new();
        let mut used_blocks: HashSet<ImmStr> = HashSet::new();
        let mut values: SecondaryMap<Value, ImmStr> = SecondaryMap::new();
        let mut blocks: SecondaryMap<Block, ImmStr> = SecondaryMap::new();

        // 块名（layout 顺序，确定性）
        for &block in &func.layout.block_order {
            let base = func
                .block_names
                .get(block)
                .map(|s| ImmStr::from(store.lookup_str(*s)))
                .unwrap_or_else(|| ImmStr::from(format!("b{}", block.index())));
            blocks.insert(block, disambiguate(base, &mut used_blocks));
        }

        // 值名（块参数 + 指令结果，layout + inst 顺序）
        for &block in &func.layout.block_order {
            for &v in func.dfg.block_param_values(block) {
                let base = func
                    .value_names
                    .get(v)
                    .map(|s| ImmStr::from(store.lookup_str(*s)))
                    .unwrap_or_else(|| ImmStr::from(format!("v{}", v.index())));
                values.insert(v, disambiguate(base, &mut used_values));
            }
            for inst in func.dfg.block_inst_iter(block) {
                for &v in &inst.results {
                    let base = func
                        .value_names
                        .get(v)
                        .map(|s| ImmStr::from(store.lookup_str(*s)))
                        .unwrap_or_else(|| ImmStr::from(format!("v{}", v.index())));
                    values.insert(v, disambiguate(base, &mut used_values));
                }
            }
        }
        // 未定义引用占位值（前向引用——第二十九轮:display 输出 `%原始名`,
        // reparse 后同样成为占位,幂等）
        for (v, vd) in func.dfg.values() {
            if let forge_ir::ir::dfg::ValueDef::UndefNamed(id) = vd.def {
                let base = ImmStr::from(store.lookup_str(id));
                values.insert(v, disambiguate(base, &mut used_values));
            }
        }

        Self { values, blocks }
    }

    pub(crate) fn value(&self, v: Value) -> &str {
        self.values.get(v).map(ImmStr::as_str).unwrap_or("?")
    }

    pub(crate) fn block(&self, b: Block) -> &str {
        self.blocks.get(b).map(ImmStr::as_str).unwrap_or("?")
    }
}

/// 类型的字节数；越界 `TypeId` ⇒ 0（display 是诊断路径，不许 panic）。
///
/// `TypeStore::size_bytes` 等查询走 fail-closed 索引（IR 良好时的快路径），
/// 所以容忍坏 IR 的调用方必须先用 `contains_type` 探一下。
pub(crate) fn size_bytes_or_zero(store: &TypeStore, ty: TypeId) -> u32 {
    if store.contains_type(ty) {
        store.size_bytes(ty)
    } else {
        0
    }
}

/// LLVM 文本类型拼写；解析器 crate 在全局初始化格式化时复用。
pub fn fmt_llvm_type(store: &TypeStore, ty: TypeId) -> String {
    // 越界 `TypeId` 打印占位符（display 是诊断路径：打印坏 IR 时不许 panic）
    let Some(entry) = store.entry_opt(ty) else {
        return format!("<bad-type:{}>", ty.index());
    };
    match entry {
        TypeEntry::Struct { name: Some(n), .. } => format!("%{}", store.lookup_str(*n)),
        TypeEntry::Struct {
            name: None,
            fields,
            is_packed,
            ..
        } => {
            let inner = fields
                .iter()
                .map(|f| fmt_llvm_type(store, f.ty))
                .collect::<Vec<_>>()
                .join(", ");
            if *is_packed {
                format!("<{{{}}}>", inner)
            } else {
                format!("{{{}}}", inner)
            }
        }
        TypeEntry::Pointer { addr_space: 0 } => "ptr".to_string(),
        TypeEntry::Pointer { addr_space } => format!("ptr addrspace({addr_space})"),
        TypeEntry::Int { bits: 0 } => "void".to_string(),
        TypeEntry::Int { bits: 1 } => "i1".to_string(),
        TypeEntry::Int { bits } => format!("i{bits}"),
        // LLVM 规范拼写：half/float/double/fp128/bfloat。非标准三段格式保留
        // `f<exp>_<mant>` 扩展（parser 可读回，LLVM 无对应类型）。
        TypeEntry::Float { fmt } => match *fmt {
            FloatFmt::F16 => "half".to_string(),
            FloatFmt::F32 => "float".to_string(),
            FloatFmt::F64 => "double".to_string(),
            FloatFmt::F128 => "fp128".to_string(),
            FloatFmt::BF16 => "bfloat".to_string(),
            other => other.name(),
        },
        TypeEntry::Vector { elem, len } => {
            format!("<{len} x {}>", fmt_llvm_type(store, *elem))
        }
        TypeEntry::ScalableVector { elem, min_len } => {
            format!("<vscale x {min_len} x {}>", fmt_llvm_type(store, *elem))
        }
        TypeEntry::Array { elem, len } => {
            format!("[{len} x {}]", fmt_llvm_type(store, *elem))
        }
        TypeEntry::Function {
            params,
            rets,
            is_vararg,
        } => {
            let p: Vec<String> = params.iter().map(|t| fmt_llvm_type(store, *t)).collect();
            let r: Vec<String> = rets.iter().map(|t| fmt_llvm_type(store, *t)).collect();
            let va = if *is_vararg { ", ..." } else { "" };
            format!("{}({}){}", r.join(", "), p.join(", "), va)
        }
        TypeEntry::Metadata => "metadata".to_string(),
        TypeEntry::Token => "token".to_string(),
        TypeEntry::Opaque => "opaque".to_string(),
    }
}
