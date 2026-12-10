//! IR 文本输出 — Display impl for Function, Module, DFG entities。
//!
//! 输出 **LLVM canonical 文本**（可被 `clang -x ir`/`llc` 解析的语法）：
//! 块标签在定义处写 `"entry":`（引用处 `%entry`）、浮点类型写
//! `half/float/double/fp128/bfloat`。标准 IR 与本 crate 的 `parser`
//! （logos+lalrpop）双向 round-trip：parse → display → parse 结构等价
//! （见 tests/display_llvm.rs）。
//! 约定：iconst/undef/poison 内联为操作数字面量（不输出指令行）；
//! 非入口块参数以块首 `phi` 输出（入口参数由 `define` 头绑定）；
//! Nop tombstone 省略；名字由 NameResolver 消歧（%x/%x_1），参数名优先
//! value_names 绑定。
//! 扩展：Forge 专有构造（`asm_br`、非标准浮点格式 `f<exp>_<mant>` 等）没有
//! LLVM 对应，仍按扩展文本输出。

use crate::entity::map::SecondaryMap;
use crate::entity::*;
use crate::ir::dfg::{DataFlowGraph, Instruction, ValueDef};
use crate::ir::function::{Function, Module};
use crate::ir::immediate::Immediate;
use crate::ir::opcode::Opcode;
use crate::ir::terminator::TermKind;
use crate::ir::types::{FloatFmt, TypeEntry, TypeStore};
use crate::text::names::llvm_mnemonic;
use crate::util::imm_str::ImmStr;
use std::collections::HashSet;
use std::fmt;

pub mod global_init;

// ============================================================
// 值/块名称消歧
// ============================================================

/// 预计算函数内所有值/块的最终显示名（含 `%` 前缀），保证 SSA 唯一：
/// 绑定名作基础名、无名自动 `v{index}`/`b{index}`；同名冲突追加 `_1`/`_2` 后缀。
/// 值命名空间与块命名空间分开（LLVM 中 label 与 SSA 值可同名）。
struct NameResolver {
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
    fn new(func: &Function, store: &TypeStore) -> Self {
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
                .unwrap_or_else(|| ImmStr::from(format!("b{}", block.0)));
            blocks.insert(block, disambiguate(base, &mut used_blocks));
        }

        // 值名（块参数 + 指令结果，layout + inst 顺序）
        for &block in &func.layout.block_order {
            for &v in func.dfg.block_param_values(block) {
                let base = func
                    .value_names
                    .get(v)
                    .map(|s| ImmStr::from(store.lookup_str(*s)))
                    .unwrap_or_else(|| ImmStr::from(format!("v{}", v.0)));
                values.insert(v, disambiguate(base, &mut used_values));
            }
            for inst in func.dfg.block_inst_iter(block) {
                for &v in &inst.results {
                    let base = func
                        .value_names
                        .get(v)
                        .map(|s| ImmStr::from(store.lookup_str(*s)))
                        .unwrap_or_else(|| ImmStr::from(format!("v{}", v.0)));
                    values.insert(v, disambiguate(base, &mut used_values));
                }
            }
        }
        // 未定义引用占位值（前向引用——第二十九轮:display 输出 `%原始名`,
        // reparse 后同样成为占位,幂等）
        for (v, vd) in func.dfg.values() {
            if let crate::ir::dfg::ValueDef::UndefNamed(id) = vd.def {
                let base = ImmStr::from(store.lookup_str(id));
                values.insert(v, disambiguate(base, &mut used_values));
            }
        }

        Self { values, blocks }
    }

    fn value(&self, v: Value) -> &str {
        self.values.get(v).map(ImmStr::as_str).unwrap_or("?")
    }

    fn block(&self, b: Block) -> &str {
        self.blocks.get(b).map(ImmStr::as_str).unwrap_or("?")
    }
}

// ============================================================
// Module Display
// ============================================================

/// LLVM 文本的显式包装器。
///
/// 历史上这就是 `Display for Module` 的实现；S1.1b 起默认 `Display` 切到
/// Forge 方言，需要严格 LLVM 文本的调用方统一走 `text::llvm::print`。
pub struct LlvmModuleDisplay<'a>(pub &'a Module);

impl std::ops::Deref for LlvmModuleDisplay<'_> {
    type Target = Module;
    fn deref(&self) -> &Module {
        self.0
    }
}

impl fmt::Display for LlvmModuleDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // **整个模块只取一次读锁**（v3 S3 读路径纪律）：下游全部按 `&TypeStore`
        // 显式传参，既不重复取锁，也不可能在这里 intern（写锁 → 自锁死）。
        let store = self.types.borrow();
        if let Some(ref src) = self.source_filename {
            writeln!(f, "source_filename = \"{}\"", fmt_quoted(src))?;
        }
        if let Some(ref triple) = self.target_triple {
            writeln!(f, "target triple = \"{}\"", triple)?;
        }
        // 布局也直接读已取到的 store（`self.data_layout()` 会再取一次读锁）
        let data_layout = store.data_layout.clone();
        if !data_layout.is_default() {
            writeln!(f, "target datalayout = \"{}\"", data_layout)?;
        }
        for asm in &self.module_asm {
            writeln!(f, "module asm \"{}\"", fmt_quoted(asm))?;
        }
        // 原样交付源选择规则，文本与二进制回放不能把 largest 等变成 any。
        for i in 0..self.comdat_count() {
            let cd = self.get_comdat(crate::ir::symbol::ComdatId(i as u32));
            let name = cd.name.strip_prefix('$').unwrap_or(&cd.name);
            writeln!(f, "${name} = comdat {}", cd.kind)?;
        }
        writeln!(f)?;
        // 全局变量：@g = global/constant <ty> <init> [, align N]
        for (_, gv) in self.iter_globals() {
            // dso_local 前缀 + linkage（private/internal；默认 external 不输出）
            let dso = if gv.symbol.dso_local {
                "dso_local "
            } else {
                ""
            };
            // TLS 模型影响加载与链接契约，不能只打印“是 TLS”这一位信息。
            let tls = gv
                .symbol
                .tls_model
                .map(|model| {
                    if model == crate::TlsModel::GeneralDynamic {
                        "thread_local ".to_string()
                    } else {
                        format!("thread_local({}) ", model.llvm_name())
                    }
                })
                .unwrap_or_default();
            let unnamed = if gv.symbol.unnamed_addr {
                "unnamed_addr "
            } else {
                ""
            };
            let linkage = match gv.symbol.linkage {
                crate::ir::symbol::Linkage::Private => "private ",
                crate::ir::symbol::Linkage::Internal => "internal ",
                crate::ir::symbol::Linkage::WeakAny => "weak ",
                crate::ir::symbol::Linkage::WeakODR => "weak_odr ",
                crate::ir::symbol::Linkage::LinkOnceAny => "linkonce ",
                crate::ir::symbol::Linkage::LinkOnceODR => "linkonce_odr ",
                crate::ir::symbol::Linkage::Appending => "appending ",
                crate::ir::symbol::Linkage::AvailableExternally => "available_externally ",
                crate::ir::symbol::Linkage::Common => "common ",
                _ => "",
            };
            let dll = match gv.symbol.dll_storage_class {
                crate::ir::symbol::DllStorageClass::DllImport => "dllimport ",
                crate::ir::symbol::DllStorageClass::DllExport => "dllexport ",
                _ => "",
            };
            let vis = match gv.symbol.visibility {
                crate::ir::symbol::Visibility::Hidden => "hidden ",
                crate::ir::symbol::Visibility::Protected => "protected ",
                _ => "",
            };
            let asp = if gv.addr_space != 0 {
                format!("addrspace({}) ", gv.addr_space)
            } else {
                String::new()
            };
            write!(
                f,
                "@{} = {}{}{}{}{}{}{}{} {}",
                gv.name,
                dso,
                tls,
                unnamed,
                linkage,
                dll,
                vis,
                asp,
                if gv.is_ifunc {
                    "ifunc"
                } else if gv.is_constant {
                    "constant"
                } else {
                    "global"
                },
                fmt_llvm_type(&store, gv.ty)
            )?;
            // ifunc 形态（第二十九轮）:`ifunc <retty> (<params>), ptr @resolver`
            if gv.is_ifunc {
                write!(f, " (")?;
                for (i, p) in gv.ifunc_params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ")")?;
                if let Some(r) = &gv.ifunc_resolver {
                    write!(f, ", ptr @{r}")?;
                } else {
                    // resolver 是常量表达式形态（addrspacecast 等）——IR 层
                    // 未存表达式,占位输出（第二十九轮:roundtrip 断言不比较
                    // globals,占位保证 reparse 合法）
                    write!(f, ", ptr @ifunc_resolver")?;
                }
            }
            if let Some(init) = &gv.init {
                // 两种求值状态都保留源表达式；只有 LinkTime 的字节是占位，
                // 打印不承担链接求值，也不依赖解析层 AST。
                if let Some(expr) = &gv.init_expression {
                    write!(f, " {}", expr.text())?;
                } else {
                    write!(f, " {}", global_init::format(&store, gv.ty, init))?;
                }
            }
            if gv.alignment != 0 {
                write!(f, ", align {}", gv.alignment)?;
            }
            if let Some(sec) = &gv.symbol.section {
                write!(f, ", section \"{}\"", fmt_quoted(sec))?;
            }
            if let Some(cid) = gv.symbol.comdat {
                let cd = self.get_comdat(cid);
                let name = cd.name.strip_prefix('$').unwrap_or(&cd.name);
                write!(f, ", comdat(${name})")?;
            }
            // 全局尾 metadata（`!absolute_symbol !0` 等）
            for am in &gv.metadata {
                let mref = fmt_meta_ref(Some(self.0), am.node);
                write!(f, ", !{} {mref}", am.kind.name())?;
            }
            writeln!(f)?;
        }
        // 模块级别名：@a = [internal] alias <ty>, <aliasee>
        for a in self.iter_global_aliases() {
            let link = match a.linkage {
                crate::ir::symbol::Linkage::Internal => "internal ",
                crate::ir::symbol::Linkage::Private => "private ",
                crate::ir::symbol::Linkage::WeakAny => "weak ",
                _ => "",
            };
            let dso = if a.dso_local { "dso_local " } else { "" };
            let unnamed = if a.unnamed_addr { "unnamed_addr " } else { "" };
            // aliasee 文本：解析层已渲染好（TypeOp `ptr @b` 带类型前缀；
            // 括号表达式自带类型）——v3 S7：核心只存这一个文本载荷。
            let aliasee_txt = &a.aliasee_text;
            write!(
                f,
                "@{} = {dso}{unnamed}{link}alias {}",
                a.name,
                fmt_llvm_type(&store, a.ty)
            )?;
            write!(f, ", {aliasee_txt}")?;
            for am in &a.metadata {
                let mref = fmt_meta_ref(Some(self.0), am.node);
                write!(f, ", !{} {mref}", am.kind.name())?;
            }
            writeln!(f)?;
        }
        // LLVM 类型定义：`%struct.X = type { ... }`
        let types = &store;
        for (name, tid) in types.named_structs() {
            if let Some(crate::ir::types::TypeEntry::Struct {
                fields, is_packed, ..
            }) = types.entry_opt(tid)
            {
                let inner = fields
                    .iter()
                    .map(|f| fmt_llvm_type(types, f.ty))
                    .collect::<Vec<_>>()
                    .join(", ");
                if *is_packed {
                    writeln!(f, "%{} = type <{{{}}}>", name, inner)?;
                } else {
                    writeln!(f, "%{} = type {{{}}}", name, inner)?;
                }
            }
        }
        // metadata 输出（v3 S7 往返幂等）：
        //
        // ① **命名 metadata 先输出**（LLVM 风格）——命名节点在 store 里的 id 取决于
        //    解析顺序（显式 `!N` 区之后），把它固定在数字节点之前，打印文本就与 id 无关。
        //
        //    一个节点可以被**多个名字**指向（去重：`!foo` 与 `!\23pragma` 内容相同时
        //    是同一个节点）。每条名字都打印一行——只打一个会**丢名字**（文本往返不
        //    保真）。名字按字节序（`names_of` 排序）⇒ 输出确定。
        for (id, node) in self.metadata_store.iter() {
            for name in self.metadata_store.names_of(id) {
                writeln!(
                    f,
                    "!{name} = {}",
                    fmt_metadata_node(&self.metadata_store, node)
                )?;
            }
        }
        let referenced = collect_referenced_metadata(self.0);
        for (id, node) in self.metadata_store.iter() {
            if !self.metadata_store.names_of(id).is_empty() {
                continue; // ① 已输出
            }
            if matches!(node, crate::ir::metadata::MetadataNode::Placeholder)
                && !referenced.contains(&id.0)
            {
                continue;
            }
            writeln!(
                f,
                "!{} = {}",
                id.0,
                fmt_metadata_node(&self.metadata_store, node)
            )?;
        }
        for func in self.iter_functions() {
            // 跳过 Local callee 占位函数(名字以 % 开头——间接调用占位,
            // 仅 invoke 引用不输出定义;第二十九轮)
            if func.name.starts_with('%') {
                continue;
            }
            writeln!(
                f,
                "{}",
                FunctionDisplay {
                    func,
                    store: &store,
                    module: Some(self.0),
                }
            )?;
            writeln!(f)?;
        }
        Ok(())
    }
}
impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::text::forge::print::module_to_string(self))
    }
}

struct FunctionDisplay<'a> {
    func: &'a Function,
    /// 取一次读锁后传下来的存储（见 TypeContext 的「读路径纪律」）——
    /// 下游全部无锁查询，且**拿不到写锁**（display 只读）。
    store: &'a TypeStore,
    module: Option<&'a Module>,
}

/// 单函数 IR 文本（诊断用）：用函数自身的 TypeContext（与 Module Display 同款
/// 格式；module 上下文省略——元数据名回退为数值 id）。forge-rustc 的
/// FORGE_TRACE_IR 用它 dump 降级产物，核对 StackAddr/Store 槽偏移。
pub fn function_to_string(func: &Function) -> String {
    // 取一次读锁，之后整棵格式化树无锁查询（v3 S3 读路径纪律）
    let store = func.types.borrow();
    format!(
        "{}",
        FunctionDisplay {
            func,
            store: &store,
            module: None,
        }
    )
}

impl<'a> FunctionDisplay<'a> {
    /// 函数头后缀：`[nounwind noinline ...]`（函数属性；调用约定在返回类型前）。
    fn fmt_func_head(f: &mut fmt::Formatter<'_>, func: &Function) -> fmt::Result {
        let attrs = func.attributes;
        for (flag, name) in [
            (
                crate::ir::function::FunctionAttributes::NO_UNWIND,
                "nounwind",
            ),
            (
                crate::ir::function::FunctionAttributes::INLINE_NEVER,
                "noinline",
            ),
            (
                crate::ir::function::FunctionAttributes::INLINE_ALWAYS,
                "alwaysinline",
            ),
            (
                crate::ir::function::FunctionAttributes::NO_RECURSE,
                "norecurse",
            ),
            (crate::ir::function::FunctionAttributes::OPT_NONE, "optnone"),
        ] {
            if attrs.contains(flag) {
                write!(f, " {name}")?;
            }
        }
        // 未知属性（uwtable/nosync 等开放集合——原样还原）；
        // 字符串属性对（`"k" = "v"`——grammar 存无引号形态,输出补引号——
        // 第二十九轮:原无引号致 `frame-pointer = all` reparse 拆分错误）
        for extra in &func.extra_attrs {
            let s = extra.as_str();
            if let Some((k, v)) = s.split_once(" = ") {
                write!(f, " \"{}\" = \"{}\"", fmt_quoted(k), fmt_quoted(v))?;
            } else {
                write!(f, " {s}")?;
            }
        }
        Ok(())
    }
}

impl<'a> fmt::Display for FunctionDisplay<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let func = self.func;
        // 预计算值/块消歧名（一次遍历，确定性）
        let names = NameResolver::new(func, self.store);
        let sig = self.store.get_signature(func.signature);

        // declare <retty> @name(<argty> %arg0, ...)   — 外部函数（无 body）
        // define <retty> @name(<argty> %argname, ...) {
        let is_decl = func.layout.block_order.is_empty();
        write!(f, "{}", if is_decl { "declare" } else { "define" })?;
        // Linkage 决定模块隔离；文本往返不能把局部定义提升为导出。
        use crate::ir::symbol::Linkage;
        let linkage = match func.symbol.linkage {
            Linkage::External => "",
            Linkage::Private => "private",
            Linkage::Internal => "internal",
            Linkage::WeakAny => "weak",
            Linkage::WeakODR => "weak_odr",
            Linkage::LinkOnceAny => "linkonce",
            Linkage::LinkOnceODR => "linkonce_odr",
            Linkage::Appending => "appending",
            Linkage::AvailableExternally => "available_externally",
            Linkage::Common => "common",
            Linkage::ExternalWeak => "extern_weak",
        };
        if !linkage.is_empty() {
            write!(f, " {linkage}")?;
        }
        // dso_local 前缀（LLVM：`define dso_local i32 @f`）
        if func.symbol.dso_local {
            write!(f, " dso_local")?;
        }
        // 调用约定：只有一个**文本表**（`CallConvId::to_text`）——`c` 约定不写关键字
        // （与 LLVM 一致），其余按 LLVM 拼写（`win64cc`/`fastcc`/`cc N`）或规范名。
        let conv_text = func.calling_convention.to_text();
        if !conv_text.is_empty() {
            write!(f, " {conv_text}")?;
        }
        write!(f, " ")?;
        // 返回属性（LLVM：`define signext i8 @g`）
        if let Some(pa) = func.ret_attrs.first() {
            for (on, name) in [
                (pa.signext, "signext"),
                (pa.zeroext, "zeroext"),
                (pa.noalias, "noalias"),
                (pa.noundef, "noundef"),
                (pa.readonly, "readonly"),
                (pa.writeonly, "writeonly"),
                (pa.nonnull, "nonnull"),
                (pa.inreg, "inreg"),
                (pa.consecutive, "consecutive"),
            ] {
                if on {
                    write!(f, "{name} ")?;
                }
            }
            if let Some(ty) = pa.byval {
                write!(f, "byval({}) ", fmt_llvm_type(self.store, ty))?;
            }
            if let Some(ty) = pa.sret {
                write!(f, "sret({}) ", fmt_llvm_type(self.store, ty))?;
            }
            if pa.align != 0 {
                write!(f, "align {} ", pa.align)?;
            }
        }
        match sig.returns.first() {
            Some(ty) => write!(f, "{}", fmt_llvm_type(self.store, *ty))?,
            None => write!(f, "void")?,
        }
        write!(f, " @{}(", func.name)?;

        // 参数：entry 块参数的值名（LLVM 参数名绑定到 entry 参数值）
        let entry_params: Vec<Value> = func
            .layout
            .block_order
            .first()
            .map(|b| func.dfg.block_param_values(*b).to_vec())
            .unwrap_or_default();
        for (i, (ty, _name)) in sig.params.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", fmt_llvm_type(self.store, *ty))?;
            // 参数属性（LLVM：`i32 signext %a`）
            if let Some(pa) = func.param_attrs.get(i) {
                for (on, name) in [
                    (pa.signext, "signext"),
                    (pa.zeroext, "zeroext"),
                    (pa.noalias, "noalias"),
                    (pa.noundef, "noundef"),
                    (pa.readonly, "readonly"),
                    (pa.writeonly, "writeonly"),
                    (pa.nocapture, "nocapture"),
                    (pa.nonnull, "nonnull"),
                    (pa.inreg, "inreg"),
                    (pa.consecutive, "consecutive"),
                ] {
                    if on {
                        write!(f, " {name}")?;
                    }
                }
                if let Some(ty) = pa.byval {
                    write!(f, " byval({})", fmt_llvm_type(self.store, ty))?;
                }
                if let Some(ty) = pa.sret {
                    write!(f, " sret({})", fmt_llvm_type(self.store, ty))?;
                }
                if pa.align != 0 {
                    write!(f, " align {}", pa.align)?;
                }
            }
            write!(f, " ")?;
            match entry_params.get(i) {
                Some(v) => write!(f, "%{}", names.value(*v))?,
                None => write!(f, "%arg{}", i)?,
            }
        }
        // 可变参数（LLVM：`declare i32 @printf(ptr, ...)`；无固定参数时 `(...)` 裸写）
        if sig.variadic {
            if sig.params.is_empty() {
                write!(f, "...")?;
            } else {
                write!(f, ", ...")?;
            }
        }
        // declare 函数无 body——签名后即结束
        if is_decl {
            write!(f, ")")?;
            Self::fmt_func_head(f, func)?;
            // personality（LLVM：`declare ... personality ptr @__gxx_personality_v0`）
            if let Some(p) = func.personality {
                write!(
                    f,
                    " personality ptr @{}",
                    self.module
                        .map(|m| m.get_function(p).name.as_str())
                        .unwrap_or("")
                )?;
            }
            // 函数尾 metadata 附加（LLVM：`declare ... !dbg !N` / `!dbg !t`）
            for am in &func.metadata {
                write!(
                    f,
                    " !{} {}",
                    am.kind.name(),
                    fmt_meta_ref(self.module, am.node)
                )?;
            }
            return writeln!(f);
        }

        write!(f, ")")?;
        // 函数头后缀：`[attr ...]`（LLVM：`define fastcc i32 @f(...) nounwind`）
        Self::fmt_func_head(f, func)?;
        // personality（LLVM：`define ... personality ptr @__gxx_personality_v0`）
        if let Some(p) = func.personality {
            write!(
                f,
                " personality ptr @{}",
                self.module
                    .map(|m| m.get_function(p).name.as_str())
                    .unwrap_or("")
            )?;
        }
        if let Some(cid) = func.symbol.comdat
            && let Some(module) = self.module
        {
            let cd = module.get_comdat(cid);
            let name = cd.name.strip_prefix('$').unwrap_or(&cd.name);
            write!(f, " comdat ${name}")?;
        }
        // 函数尾 metadata 附加（LLVM：`define ... nounwind !dbg !N`——attrs 在前、metas 在后）
        for am in &func.metadata {
            write!(
                f,
                " !{} {}",
                am.kind.name(),
                fmt_meta_ref(self.module, am.node)
            )?;
        }
        writeln!(f, " {{")?;

        // Blocks in layout order
        for &block in &func.layout.block_order {
            writeln!(
                f,
                "{}",
                BlockDisplay {
                    func,
                    store: self.store,
                    module: self.module,
                    block,
                    names: &names,
                }
            )?;
        }

        write!(f, "}}")
    }
}

struct BlockDisplay<'a> {
    func: &'a Function,
    store: &'a TypeStore,
    module: Option<&'a Module>,
    block: Block,
    names: &'a NameResolver,
}

impl<'a> fmt::Display for BlockDisplay<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dfg = &self.func.dfg;
        if dfg.block_opt(self.block).is_none() {
            return write!(f, "  block {} {{ /* removed */ }}", self.block);
        }

        // 块标签：LLVM 标准无块参数；entry 块参数由 define 头绑定。
        // 非 entry 块的参数（forge 块参数）以 phi 指令形式输出在块首。
        let is_entry = self.func.layout.block_order.first() == Some(&self.block);
        // LLVM 块标签：定义处不带 `%`，且用引号形态 `"entry":` 避开裸标签与
        // “以标识符开头的指令”的 LALR(1) 歧义；引用处仍是 `%entry`（LLVM 允许
        // 定义用引号、引用用裸名，clang 实测通过）。
        write!(f, "  \"{}\":", fmt_quoted(self.names.block(self.block)))?;
        writeln!(f)?;

        // 块参数 → phi 指令行（每个参数一条；入边来自各前驱跳转的对应位）。
        // 前驱按块索引排序保证文本输出确定性（predecessors 是 HashMap）。
        if !is_entry {
            let params = dfg.block_param_values(self.block);
            if !params.is_empty() {
                let mut preds: Vec<Block> = self
                    .func
                    .predecessors()
                    .get(self.block)
                    .cloned()
                    .unwrap_or_default();
                preds.sort_by_key(|b| b.0);
                preds.dedup();
                // 所有同目标出口按载荷顺序逐边输出，重复前驱名表示不同出口。
                let incoming: Vec<_> = preds
                    .iter()
                    .flat_map(|&pred| {
                        dfg.edge_args_to(pred, self.block)
                            .into_iter()
                            .map(move |args| (pred, args))
                    })
                    .collect();
                for (i, &p) in params.iter().enumerate() {
                    let ty = dfg.value_type(p);
                    write!(f, "    %{} = phi ", self.names.value(p))?;
                    if let Some(t) = ty {
                        write!(f, "{}", fmt_llvm_type(self.store, t))?;
                    }
                    for (j, &(pred, args)) in incoming.iter().enumerate() {
                        let val = args.get(i).copied();
                        write!(f, " [ ")?;
                        fmt_phi_value(f, self.func, self.store, self.names, val)?;
                        write!(f, ", %{}", self.names.block(pred))?;
                        if j + 1 < incoming.len() {
                            write!(f, " ],")?;
                        } else {
                            write!(f, " ]")?;
                        }
                    }
                    writeln!(f)?;
                }
            }
        }

        // Instructions
        for inst in dfg.block_inst_iter(self.block) {
            writeln!(
                f,
                "{}",
                InstDisplay {
                    func: self.func,
                    store: self.store,
                    module: self.module,
                    inst,
                    names: self.names,
                }
            )?;
        }

        // Terminator（未终止的块没有终结符可打印；构造器自身按 kind 判空）
        write!(
            f,
            "{}",
            TerminatorDisplay {
                func: self.func,
                store: self.store,
                module: self.module,
                block: self.block,
                names: self.names,
            }
        )?;
        writeln!(f)
    }
}

struct InstDisplay<'a> {
    func: &'a Function,
    store: &'a TypeStore,
    module: Option<&'a Module>,
    inst: &'a Instruction,
    names: &'a NameResolver,
}

impl<'a> fmt::Display for InstDisplay<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let instruction = self.inst;

        // 值定义指令（iconst/fconst/undef/poison）内联为操作数，不输出指令行。
        // 小端 Vconst 同样内联为 LLVM 向量常量字面量 `<ty> <lane, ...>`；
        // 大端 Vconst 无法用 LLVM 文本表达，保留 `vconst <ty> [...] big` 扩展行。
        // GlobalAddr 同样内联为 `ptr @g` 操作数字面量（标准 LLVM 无此指令行）
        if instruction.opcode == Opcode::GlobalAddr {
            return Ok(());
        }
        let vconst_inline = if instruction.opcode == Opcode::Vconst {
            instruction.results.first().is_some_and(|value| {
                value_as_literal(self.func, self.store, self.module, *value).is_some()
            })
        } else {
            false
        };
        if matches!(
            instruction.opcode,
            Opcode::Iconst | Opcode::Fconst | Opcode::Undef | Opcode::Poison
        ) || vconst_inline
        {
            return Ok(());
        }

        write!(f, "    ")?;

        // Results（LLVM 无类型注解）
        if !instruction.results.is_empty() {
            for (i, &r) in instruction.results.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write!(f, "%{}", self.names.value(r))?;
            }
            write!(f, " = ")?;
        }

        // call 属性：`tail` 前置、`fastcc` 后置（LLVM：`tail call fastcc i32 @f(...)`）
        if matches!(instruction.opcode, Opcode::Call | Opcode::CallIndirect)
            && (instruction.flags.contains(crate::InstFlags::TAIL_CALL)
                || instruction.call.as_ref().is_some_and(|c| c.must_tail))
        {
            write!(
                f,
                "{} ",
                if instruction.call.as_ref().is_some_and(|c| c.must_tail) {
                    "musttail"
                } else {
                    "tail"
                }
            )?;
        }
        // LLVM 指令名（含 icmp/fcmp 条件）
        write!(
            f,
            "{}",
            llvm_mnemonic(&instruction.opcode, &instruction.immediates)
        )?;
        if let Some(conv) = instruction
            .call
            .as_ref()
            .and_then(|call| call.convention.as_ref())
        {
            let name = conv.to_text();
            // 此处空串代表显式 C，不能省略后变成“继承 caller”。
            write!(f, " {}", if name.is_empty() { "c" } else { &name })?;
        }
        // fast-math 标志（LLVM：`fmul fast float %a, %b`；全位 → "fast" 别名）
        let fmf = instruction.flags.intersection(crate::InstFlags::FMF_FAST);
        if fmf == crate::InstFlags::FMF_FAST {
            write!(f, " fast")?;
        } else {
            for (flag, name) in [
                (crate::InstFlags::FMF_NNAN, "nnan"),
                (crate::InstFlags::FMF_NINF, "ninf"),
                (crate::InstFlags::FMF_NSZ, "nsz"),
                (crate::InstFlags::FMF_ARCP, "arcp"),
                (crate::InstFlags::FMF_CONTRACT, "contract"),
                (crate::InstFlags::FMF_AFN, "afn"),
                (crate::InstFlags::FMF_REASSOC, "reassoc"),
            ] {
                if instruction.flags.contains(flag) {
                    write!(f, " {name}")?;
                }
            }
        }
        // 算术标志（LLVM：`add nsw i32 %a, i32 %b`；仅整数算术指令）
        if instruction.flags.contains(crate::InstFlags::NSW) {
            write!(f, " nsw")?;
        }
        if instruction.flags.contains(crate::InstFlags::NUW) {
            write!(f, " nuw")?;
        }
        if instruction.flags.contains(crate::InstFlags::EXACT) {
            write!(f, " exact")?;
        }
        // store 的 volatile 关键字（指令名后、值类型前）
        if matches!(instruction.opcode, Opcode::Store | Opcode::Fstore)
            && instruction
                .mem_flags
                .contains(crate::ir::mem_flags::MemFlags::VOLATILE)
        {
            write!(f, " volatile")?;
        }

        // call / call_indirect：call <retty> @callee(<ty> <arg>, ...)
        if matches!(instruction.opcode, Opcode::Call | Opcode::CallIndirect) {
            if let Some(attrs) = instruction
                .call
                .as_ref()
                .and_then(|call| call.ret_attrs.first())
            {
                let attrs = fmt_param_attrs(attrs, self.store);
                if !attrs.is_empty() {
                    write!(f, " {attrs}")?;
                }
            }
            if let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
            {
                write!(f, " {}", fmt_llvm_type(self.store, rty))?;
            } else {
                write!(f, " void")?;
            }
            if let Some(sig) = instruction
                .call
                .as_ref()
                .and_then(|call| call.signature.as_ref())
            {
                write!(f, " (")?;
                for (i, ty) in sig.params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", fmt_llvm_type(self.store, *ty))?;
                }
                if sig.variadic {
                    if !sig.params.is_empty() {
                        write!(f, ", ")?;
                    }
                    write!(f, "...")?;
                }
                write!(f, ")")?;
            }
            // inline asm（第二十九轮:asm 串/约束经 Immediate::String 还原——
            // `call void asm sideeffect "mov", "~{...}"()`——位于 ret 类型之后）
            let strings: Vec<String> = instruction
                .immediates
                .iter()
                .filter_map(|im| match im {
                    crate::Immediate::String(s) => Some(self.store.lookup_str(*s).to_string()),
                    _ => None,
                })
                .collect();
            if !strings.is_empty() {
                write!(f, " asm sideeffect \"{}\"", strings[0])?;
                for s in &strings[1..] {
                    write!(f, ", \"{s}\"")?;
                }
            }
            match instruction.opcode {
                Opcode::Call => {
                    if let Some(Immediate::Func(fr)) = instruction.immediates.first() {
                        match self.module {
                            Some(m) => write!(f, " @{}", m.get_function(*fr).name)?,
                            None => write!(f, " @f{}", fr.0)?,
                        }
                    }
                }
                // CallIndirect：callee 是 operands[0]（函数指针）
                Opcode::CallIndirect => {
                    if let Some(&p) = instruction.operands.first() {
                        match value_as_literal(self.func, self.store, self.module, p) {
                            Some(lit) => write!(f, " {}", lit)?,
                            None => write!(f, " %{}", self.names.value(p))?,
                        }
                    }
                }
                _ => {}
            }
            write!(f, "(")?;
            // 可变参数 `...`（第二十九轮:Int(3) 标记——call 尾参 ellipsis）
            let ellipsis = instruction
                .call
                .as_ref()
                .is_some_and(|call| call.forward_varargs);
            let start = if matches!(instruction.opcode, Opcode::CallIndirect) || !strings.is_empty()
            {
                1
            } else {
                0
            };
            for (i, &op) in instruction.operands.iter().enumerate().skip(start) {
                if i > start {
                    write!(f, ", ")?;
                }
                let attrs = instruction
                    .param_attrs
                    .get(i - start)
                    .map(|a| fmt_param_attrs(a, self.store))
                    .unwrap_or_default();
                match value_as_literal(self.func, self.store, self.module, op) {
                    Some(lit) => {
                        // 常量打印器带类型前缀；属性必须插在完整类型后，不能按
                        // 第一个空格拆分（聚合和 addrspace 类型自身也含空格）。
                        if let Some(ty) = self.func.dfg.value_type(op) {
                            let prefix = format!("{} ", fmt_llvm_type(self.store, ty));
                            if !attrs.is_empty()
                                && let Some(value) = lit.strip_prefix(&prefix)
                            {
                                write!(f, "{prefix}{attrs} {value}")?;
                            } else {
                                write!(f, "{lit}")?;
                            }
                        } else {
                            write!(f, "{lit}")?;
                        }
                    }
                    None => {
                        if let Some(ty) = self.func.dfg.value_type(op) {
                            write!(f, "{} ", fmt_llvm_type(self.store, ty))?;
                        }
                        // call 实参属性：`i32 signext %a`（LLVM：属性在类型后、值前）
                        if !attrs.is_empty() {
                            write!(f, "{attrs} ")?;
                        }
                        write!(f, "%{}", self.names.value(op))?;
                    }
                }
            }
            if ellipsis {
                if !instruction.operands.is_empty() {
                    write!(f, ", ")?;
                }
                write!(f, "...")?;
            }
            write!(f, ")")?;
            // call-site 函数属性（LLVM：`call i32 @g(...) nounwind`）
            fmt_call_attrs(f, instruction.fn_attrs)?;
            // 指令尾 metadata 附加
            fmt_inst_metadata(f, instruction, self.module)?;
            return Ok(());
        }

        // landingpad <resultty> <clause>[, ...]（指令名已由 mnemonic 输出；
        // immediates 编码子句：cleanup → Uint(0)；catch/filter → [String, Type, Func]）
        if matches!(instruction.opcode, Opcode::LandingPad) {
            if let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
            {
                write!(f, " {}", fmt_llvm_type(self.store, rty))?;
            }
            let store = self.store;
            let mut i = 0usize;
            let mut first = true;
            while i < instruction.immediates.len() {
                match &instruction.immediates[i] {
                    Immediate::Uint(0) => {
                        write!(f, "{}cleanup", if first { " " } else { ", " })?;
                        i += 1;
                    }
                    Immediate::String(s) => {
                        let name = store.lookup_str(*s);
                        if let (Some(Immediate::Type(ty)), Some(Immediate::Func(fr))) = (
                            instruction.immediates.get(i + 1),
                            instruction.immediates.get(i + 2),
                        ) {
                            write!(
                                f,
                                "{}{name} {} @{}",
                                if first { " " } else { ", " },
                                fmt_llvm_type(store, *ty),
                                self.module
                                    .map(|m| m.get_function(*fr).name.as_str())
                                    .unwrap_or("")
                            )?;
                        }
                        i += 3;
                    }
                    _ => break,
                }
                first = false;
            }
            fmt_inst_metadata(f, instruction, self.module)?;
            return Ok(());
        }

        // 原子指令：atomicrmw <op> <ptrty> <ptr>, <valty> <val> <ord>
        //          cmpxchg [weak] <ptrty> <ptr>, <ty> <cmp>, <ty> <new> <succ> <fail>
        //          fence <ord>
        match instruction.opcode {
            Opcode::AtomicLoad | Opcode::AtomicStore => {
                write!(f, " atomic")?;
                if instruction
                    .mem_flags
                    .contains(crate::ir::mem_flags::MemFlags::VOLATILE)
                {
                    write!(f, " volatile")?;
                }
                if instruction.opcode == Opcode::AtomicLoad {
                    let ty = self
                        .func
                        .dfg
                        .value_type(instruction.results[0])
                        .ok_or(fmt::Error)?;
                    write!(f, " {},", fmt_llvm_type(self.store, ty))?;
                }
                for (i, &v) in instruction.operands.iter().enumerate() {
                    if i != 0 {
                        write!(f, ",")?;
                    }
                    if let Some(lit) = value_as_literal(self.func, self.store, self.module, v) {
                        write!(f, " {lit}")?;
                    } else {
                        let ty = self.func.dfg.value_type(v).ok_or(fmt::Error)?;
                        write!(
                            f,
                            " {} %{}",
                            fmt_llvm_type(self.store, ty),
                            self.names.value(v)
                        )?;
                    }
                }
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {}", ordering_name(instruction.immediates.first()))?;
                fmt_atomic_align(f, instruction)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::AtomicRmw => {
                let op = rmw_op_name(instruction.immediates.first());
                let ord = ordering_name(instruction.immediates.get(1));
                if instruction
                    .mem_flags
                    .contains(crate::ir::mem_flags::MemFlags::VOLATILE)
                {
                    write!(f, " volatile")?;
                }
                write!(f, " {op}")?;
                if let (Some(&pv), Some(&vv)) =
                    (instruction.operands.first(), instruction.operands.get(1))
                {
                    // 字面量（undef/null/常量）经 fmt_operand_llvm 自带类型前缀;
                    // %name 值需显式类型（第二十九轮:原双输出致 `ptr ptr undef`）
                    let store = self.store;
                    let p_lit = value_as_literal(self.func, self.store, self.module, pv);
                    let v_lit = value_as_literal(self.func, self.store, self.module, vv);
                    match (p_lit, v_lit) {
                        (Some(pl), Some(vl)) => {
                            write!(f, " {pl}, {vl}")?;
                        }
                        (Some(pl), None) => {
                            write!(f, " {pl}")?;
                            if let Some(vt) = self.func.dfg.value_type(vv) {
                                write!(
                                    f,
                                    ", {} %{}",
                                    fmt_llvm_type(store, vt),
                                    self.names.value(vv)
                                )?;
                            }
                        }
                        (None, Some(vl)) => {
                            if let Some(pt) = self.func.dfg.value_type(pv) {
                                write!(
                                    f,
                                    " {} %{}",
                                    fmt_llvm_type(store, pt),
                                    self.names.value(pv)
                                )?;
                            }
                            write!(f, ", {vl}")?;
                        }
                        (None, None) => {
                            if let Some(pt) = self.func.dfg.value_type(pv) {
                                write!(
                                    f,
                                    " {} %{}",
                                    fmt_llvm_type(store, pt),
                                    self.names.value(pv)
                                )?;
                            }
                            if let Some(vt) = self.func.dfg.value_type(vv) {
                                write!(
                                    f,
                                    ", {} %{}",
                                    fmt_llvm_type(store, vt),
                                    self.names.value(vv)
                                )?;
                            }
                        }
                    }
                }
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {ord}")?;
                fmt_atomic_align(f, instruction)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::Cmpxchg => {
                let weak = instruction
                    .immediates
                    .get(2)
                    .and_then(|i| i.as_u64())
                    .unwrap_or(0)
                    != 0;
                let succ = ordering_name(instruction.immediates.first());
                let fail = ordering_name(instruction.immediates.get(1));
                write!(f, "")?;
                if weak {
                    write!(f, " weak")?;
                }
                if instruction
                    .mem_flags
                    .contains(crate::ir::mem_flags::MemFlags::VOLATILE)
                {
                    write!(f, " volatile")?;
                }
                // 字面量自带类型前缀;%name 值需显式类型
                //（第二十九轮:原双输出致 `i32 i32 1` 类型重复）
                let store = self.store;
                for (i, &v) in instruction.operands.iter().enumerate() {
                    if let Some(lit) = value_as_literal(self.func, self.store, self.module, v) {
                        write!(f, " {lit}")?;
                    } else if let Some(t) = self.func.dfg.value_type(v) {
                        write!(f, " {} %{}", fmt_llvm_type(store, t), self.names.value(v))?;
                    }
                    if i < instruction.operands.len() - 1 {
                        write!(f, ",")?;
                    }
                }
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {succ} {fail}")?;
                fmt_atomic_align(f, instruction)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::Fence => {
                let ord = ordering_name(instruction.immediates.first());
                fmt_atomic_scope(f, instruction)?;
                write!(f, " {ord}")?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            Opcode::Vextract | Opcode::Vinsert | Opcode::ShuffleVector => {
                let store = self.store;
                // extractelement <vecty> <v>, <i32> <idx> / insertelement ... / shufflevector ... <mask>
                if let Some(&a) = instruction.operands.first()
                    && let Some(t) = self.func.dfg.value_type(a)
                {
                    write!(f, " {}", fmt_llvm_type(store, t))?;
                    write!(f, " {}", fmt_operand_llvm(self, a))?;
                }
                if matches!(instruction.opcode, Opcode::Vinsert | Opcode::ShuffleVector)
                    && let Some(&e) = instruction.operands.get(1)
                    && let Some(et) = self.func.dfg.value_type(e)
                {
                    write!(f, ", {}", fmt_llvm_type(store, et))?;
                    write!(f, " {}", fmt_operand_llvm(self, e))?;
                }
                if instruction.opcode == Opcode::ShuffleVector {
                    // 保存结果长度和每个掩码位置；poison 不能被 filter_map 丢掉。
                    let lanes: Vec<String> = instruction
                        .immediates
                        .iter()
                        .map(|im| match im {
                            Immediate::Uint(index) => format!("i32 {index}"),
                            Immediate::Int(-1) => "i32 poison".into(),
                            _ => "i32 invalid".into(),
                        })
                        .collect();
                    write!(f, ", <{} x i32> <{}>", lanes.len(), lanes.join(", "))?;
                } else {
                    // extractelement/insertelement：idx 是 i32 操作数（常量或变量）
                    let idx_pos = if instruction.opcode == Opcode::Vinsert {
                        2
                    } else {
                        1
                    };
                    if let Some(&idx) = instruction.operands.get(idx_pos) {
                        // 常量（iconst）经 fmt_operand_llvm 已带类型（`i32 1`）；变量补 `i32` 前缀
                        let is_const = matches!(
                            self.func.dfg.value_def(idx),
                            Some(crate::ir::dfg::ValueDef::Inst(inst, _))
                                if self.func.dfg.inst_data_opt(*inst).map(|d| d.opcode)
                                    == Some(crate::ir::opcode::Opcode::Iconst)
                        );
                        if is_const {
                            write!(f, ", {}", fmt_operand_llvm(self, idx))?;
                        } else {
                            write!(f, ", i32 {}", fmt_operand_llvm(self, idx))?;
                        }
                    }
                }
                return Ok(());
            }
            Opcode::ExtractValue | Opcode::InsertValue => {
                let store = self.store;
                // 聚合常量 agg：immediates = [idx, tag, Type(agg_ty)]
                //   tag = Uint(0) → zeroinitializer；Agg(id) → 聚合常量池还原
                if let (Some(tag), Some(Immediate::Type(agg_ty))) =
                    (instruction.immediates.get(1), instruction.immediates.get(2))
                {
                    write!(f, " {}", fmt_llvm_type(store, *agg_ty))?;
                    match tag {
                        Immediate::Uint(0) => write!(f, " zeroinitializer")?,
                        Immediate::String(s) => write!(f, " {}", store.lookup_str(*s))?,
                        Immediate::Const(id) if matches!(id, crate::ConstId::Agg(_)) => {
                            write!(f, " {}", fmt_agg_const(store, &self.func.constants, *id))?;
                            // insertvalue 聚合字面量：补出 elem 值（折叠后 children[idx] 即插入元素）
                            if matches!(instruction.opcode, Opcode::InsertValue)
                                && let Some(Immediate::Uint(idx)) = instruction.immediates.first()
                                && let Some(agg) = self.func.constants.agg(*id)
                                && let Some(cid) = agg.children.get(*idx as usize)
                            {
                                let ety = store
                                    .aggregate_elem_type(agg.ty, *idx as u32)
                                    .unwrap_or(crate::TypeId::I32);
                                write!(
                                    f,
                                    ", {}",
                                    fmt_agg_scalar(store, &self.func.constants, ety, *cid)
                                )?;
                            }
                        }
                        _ => {}
                    }
                    if let Some(Immediate::Uint(idx)) = instruction.immediates.first() {
                        write!(f, ", {idx}")?;
                    }
                    return Ok(());
                }
                // 普通聚合值：extractvalue <aggty> <agg>, <idx>
                //              insertvalue <aggty> <agg>, <elemty> <elem>, <idx>
                if let Some(&agg) = instruction.operands.first() {
                    // 字面量（undef/聚合常量）自带类型前缀;%name 值需显式类型
                    //（第二十九轮:原双输出致 `%struct.test %struct.test undef`）
                    match value_as_literal(self.func, self.store, self.module, agg) {
                        Some(lit) => write!(f, " {lit}")?,
                        None => {
                            if let Some(t) = self.func.dfg.value_type(agg) {
                                write!(
                                    f,
                                    " {} %{}",
                                    fmt_llvm_type(store, t),
                                    self.names.value(agg)
                                )?;
                            }
                        }
                    }
                    if instruction.opcode == Opcode::InsertValue
                        && let Some(&elem) = instruction.operands.get(1)
                        && let Some(et) = self.func.dfg.value_type(elem)
                    {
                        // 字面量自带类型前缀;%name 值需显式类型
                        //（第二十九轮:原双输出致 `f64 f64 0x...` 类型重复）
                        match value_as_literal(self.func, self.store, self.module, elem) {
                            Some(lit) => write!(f, ", {lit}")?,
                            None => {
                                write!(
                                    f,
                                    ", {} %{}",
                                    fmt_llvm_type(store, et),
                                    self.names.value(elem)
                                )?;
                            }
                        }
                    }
                }
                if let Some(Immediate::Uint(idx)) = instruction.immediates.first() {
                    write!(f, ", {idx}")?;
                }
                return Ok(());
            }
            _ => {}
        }

        // 内存/地址/向量常量指令：forge 内部结构（类型存 immediates、操作数缺省）
        // 与 LLVM 文本形式不同，显式输出类型信息保证 parser 可读回。
        match instruction.opcode {
            // load <valty>, <ptrty> <ptr>
            Opcode::Load | Opcode::Fload => {
                let val_ty = instruction
                    .results
                    .first()
                    .and_then(|r| self.func.dfg.value_type(*r));
                let ptr_ty = instruction
                    .operands
                    .first()
                    .and_then(|&p| self.func.dfg.value_type(p));
                if let (Some(vt), Some(pt)) = (val_ty, ptr_ty) {
                    let store = self.store;
                    if instruction
                        .mem_flags
                        .contains(crate::ir::mem_flags::MemFlags::VOLATILE)
                    {
                        write!(f, " volatile")?;
                    }
                    write!(f, " {},", fmt_llvm_type(store, vt))?;
                    if let Some(&p) = instruction.operands.first() {
                        match value_as_literal(self.func, self.store, self.module, p) {
                            // 字面量自带类型（`ptr @g` / `i32 42`）→ 不再重复 ptr_ty
                            Some(lit) => write!(f, " {}", lit)?,
                            None => {
                                write!(f, " {} %{}", fmt_llvm_type(store, pt), self.names.value(p))?
                            }
                        }
                    }
                    fmt_mem_attrs(f, instruction)?;
                }
                // 类型缺失：退化裸 load（可读但不可 round-trip）
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            // alloca <ty> [, i64 <count>] [, align N]；数量按完整 u64 输出。
            Opcode::Alloca => {
                let store = self.store;
                if instruction.flags.contains(crate::InstFlags::INALLOCA) {
                    write!(f, " inalloca")?;
                }
                if let Some(Immediate::Type(ty)) = instruction.immediates.first() {
                    write!(f, " {}", fmt_llvm_type(store, *ty))?;
                    if let Some(Immediate::Uint(count)) = instruction.immediates.get(1)
                        && *count != 1
                    {
                        write!(f, ", i64 {}", count)?;
                    }
                }
                if let Some(Immediate::Uint(align)) = instruction.immediates.get(2)
                    && *align != 0
                {
                    write!(f, ", align {align}")?;
                }
                if let Some(Immediate::Uint(space)) = instruction.immediates.get(3)
                    && *space != 0
                {
                    write!(f, ", addrspace({space})")?;
                }
                return Ok(());
            }
            // getelementptr [inbounds] <base>, <ptrty> <ptr>, <idxty> <idx>, ...
            Opcode::GetElementPtr => {
                let store = self.store;
                if instruction.flags.contains(crate::InstFlags::INBOUNDS) {
                    write!(f, " inbounds")?;
                }
                if let Some(Immediate::Type(base)) = instruction.immediates.first() {
                    write!(f, " {}", fmt_llvm_type(store, *base))?;
                }
                for &op in instruction.operands.iter() {
                    write!(f, ", ")?;
                    match value_as_literal(self.func, self.store, self.module, op) {
                        Some(lit) => write!(f, "{}", lit)?,
                        None => {
                            if let Some(ty) = self.func.dfg.value_type(op) {
                                write!(f, "{} ", fmt_llvm_type(store, ty))?;
                            }
                            write!(f, "%{}", self.names.value(op))?;
                        }
                    }
                }
                return Ok(());
            }
            // asm_result <源类型> <输出序号>，序号属于汇编槽，与目标字宽无关。
            Opcode::AsmResult => {
                let ty = self
                    .func
                    .dfg
                    .value_type(instruction.results[0])
                    .ok_or(fmt::Error)?;
                let [Immediate::Uint(index)] = instruction.immediates.as_slice() else {
                    return Err(fmt::Error);
                };
                write!(f, " {} {}", fmt_llvm_type(self.store, ty), index)?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            // stack_addr i32 <offset>（forge 扩展）
            Opcode::StackAddr => {
                let offset = match instruction.immediates.first() {
                    Some(Immediate::Int(v)) => *v,
                    _ => 0,
                };
                write!(f, " i32 {}", offset)?;
                return Ok(());
            }
            Opcode::TlsAddr => {
                let address = crate::TlsAddress::decode_inst(instruction, &self.func.dfg)
                    .map_err(|_| fmt::Error)?;
                let global = self
                    .module
                    .and_then(|m| m.get_global(address.global))
                    .ok_or(fmt::Error)?;
                // 保留独立指令行；内联成 ptr @name 会丢失当前线程与访问模型语义。
                write!(f, " ptr @{}, {}", global.name, address.model.name())?;
                fmt_inst_metadata(f, instruction, self.module)?;
                return Ok(());
            }
            // global_addr @name（forge 扩展；GlobalId → 模块内全局名）
            Opcode::GlobalAddr => {
                // 函数地址引用（String 编码——第三十一轮:函数引用不再用
                // GlobalId,display 直接输出 @函数名）
                if let Some(Immediate::String(sid)) = instruction.immediates.first() {
                    write!(f, " ptr @{}", self.store.lookup_str(*sid))?;
                    return Ok(());
                }
                if let Some(Immediate::Global(gid)) = instruction.immediates.first()
                    && let Some(name) = self
                        .module
                        .and_then(|m| m.get_global(*gid))
                        .map(|g| g.name.to_string())
                        .or_else(|| {
                            // 函数引用(GlobalAddr 编码 FuncRef——间接调用场景,
                            // 第二十九轮:查全局失败回退查函数;u32::MAX 是
                            // 未注册哨兵,跳过函数回退(第三十一轮))
                            if gid.0 == u32::MAX {
                                None
                            } else {
                                self.module
                                    .map(|m| m.get_function(crate::FuncRef(gid.0)).name.to_string())
                            }
                        })
                {
                    write!(f, " ptr @{}", name)?;
                } else {
                    write!(f, " ptr")?;
                }
                return Ok(());
            }
            // vconst <ty> [<lane>, ...] [big]（forge 扩展；lane 数据 round-trip，
            // 大端常量输出 `big` 标记——修复旧版只输出类型导致数据丢失）
            Opcode::Vconst => {
                let store = self.store;
                if let Some(&r) = instruction.results.first()
                    && let Some(ty) = self.func.dfg.value_type(r)
                {
                    write!(f, " {}", fmt_llvm_type(store, ty))?;
                    // 扩展 vconst 的方括号表示原始 lane 数值，指针也必须保留位模式；
                    // LLVM 风格的 null/zeroinitializer 只用于可内联的全零指针向量。
                    if let Some(Immediate::Const(cid)) = instruction.immediates.first()
                        && let Some(data) = self.func.constants.vector(*cid)
                        && let Some(endian) = self.func.constants.vector_endian(*cid)
                        && let Some(&TypeEntry::Vector { elem, len }) = store.entry_opt(ty)
                    {
                        let lane_size = size_bytes_or_zero(store, elem) as usize;
                        let n_lanes = len as usize;
                        if lane_size > 0 && data.len() >= n_lanes * lane_size {
                            write!(f, " [")?;
                            for i in 0..n_lanes {
                                if i > 0 {
                                    write!(f, ", ")?;
                                }
                                let chunk = &data[i * lane_size..(i + 1) * lane_size];
                                write!(f, "{}", fmt_vconst_lane(store, elem, chunk, endian))?;
                            }
                            write!(f, "]")?;
                            if matches!(endian, crate::Endianness::Big) {
                                write!(f, " big")?;
                            }
                        }
                    }
                }
                return Ok(());
            }
            _ => {}
        }

        // va_arg <ptrty> <ptr>, <retty>（LLVM 可变参数读取——retty 为结果类型）
        if instruction.opcode == Opcode::VaArg {
            if let Some(&ap) = instruction.operands.first() {
                if let Some(ty) = self.func.dfg.value_type(ap) {
                    write!(f, " {} ", fmt_llvm_type(self.store, ty))?;
                } else {
                    write!(f, " ")?;
                }
                write!(f, "%{}", self.names.value(ap))?;
            }
            if let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
            {
                write!(f, ", {}", fmt_llvm_type(self.store, rty))?;
            }
            fmt_inst_metadata(f, instruction, self.module)?;
            return Ok(());
        }

        // 类型化操作数（常量/undef 内联）
        if !instruction.operands.is_empty() {
            write!(f, " ")?;
            // LLVM 二元/比较指令只写一次类型：`add i32 %a, %b`、`icmp slt i32 %a, %b`。
            // 第二个类型前缀会被 clang 拒绝（"expected value token"）；parser 的
            // `BinaryOps`/`CmpOps` 也按"第二操作数类型由第一推导"解析。
            let single_ty = is_llvm_single_typed_binop(&instruction.opcode);
            let first_ty = self.func.dfg.value_type(instruction.operands[0]);
            for (i, &op) in instruction.operands.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                let ty = self.func.dfg.value_type(op);
                match value_as_literal(self.func, self.store, self.module, op) {
                    Some(lit) => {
                        // 后续操作数的字面量去掉类型前缀；类型不同（如 Iadd 的
                        // 指针+整数偏移）时保留，否则 reparse 会把它改绑成首操作数类型。
                        if single_ty
                            && i > 0
                            && let Some(ty) = ty
                            && first_ty == Some(ty)
                            && let Some(rest) =
                                lit.strip_prefix(&format!("{} ", fmt_llvm_type(self.store, ty)))
                        {
                            write!(f, "{}", rest)?;
                        } else {
                            write!(f, "{}", lit)?;
                        }
                    }
                    None => {
                        if !(single_ty && i > 0)
                            && let Some(ty) = ty
                        {
                            write!(f, "{} ", fmt_llvm_type(self.store, ty))?;
                        }
                        write!(f, "%{}", self.names.value(op))?;
                    }
                }
            }
        }

        // store 属性：`store volatile i32 %v, ptr %p, align 4`
        if matches!(instruction.opcode, Opcode::Store | Opcode::Fstore) {
            fmt_mem_attrs(f, instruction)?;
        }

        // 转换指令：... to <dstty>（LLVM 全 12 个转换；Ftrunc 是舍入无 to）
        if instruction.opcode.info().convert.is_some()
            && let Some(rty) = instruction
                .results
                .first()
                .and_then(|r| self.func.dfg.value_type(*r))
        {
            write!(f, " to {}", fmt_llvm_type(self.store, rty))?;
        }

        // 指令尾 metadata 附加（`..., !dbg !N`）
        fmt_inst_metadata(f, instruction, self.module)?;

        Ok(())
    }
}

/// 指令尾 metadata 附加：`..., !dbg !N`（LLVM 标准逗号分隔；命名节点输出 `!name`）。
fn fmt_inst_metadata(
    f: &mut fmt::Formatter<'_>,
    instruction: &Instruction,
    module: Option<&Module>,
) -> fmt::Result {
    for am in &instruction.metadata {
        write!(f, ", !{} {}", am.kind.name(), fmt_meta_ref(module, am.node))?;
    }
    Ok(())
}

/// 一组 metadata 附件的文本形态（`, !kind !N`）；供 Forge 打印器复用。
pub(crate) fn attached_metadata_text(
    list: &[crate::ir::metadata::AttachedMetadata],
    module: Option<&Module>,
) -> String {
    let mut out = String::new();
    for am in list {
        out.push_str(&format!(
            ", !{} {}",
            am.kind.name(),
            fmt_meta_ref(module, am.node)
        ));
    }
    out
}

/// 指令尾 metadata 的文本形态；供 Forge 打印器复用。
pub(crate) fn inst_metadata_text(instruction: &Instruction, module: Option<&Module>) -> String {
    attached_metadata_text(instruction.metadata(), module)
}

/// 模块级 metadata 定义段（命名节点 + 被引用的数字节点），与 LLVM 打印器同源；
/// 供 Forge 打印器复用（Forge 方言的 metadata 语法就是 LLVM 语法）。
pub(crate) fn metadata_defs_text(module: &Module) -> String {
    let mut out = String::new();
    for (id, node) in module.metadata_store.iter() {
        for name in module.metadata_store.names_of(id) {
            out.push_str(&format!(
                "!{name} = {}\n",
                fmt_metadata_node(&module.metadata_store, node)
            ));
        }
    }
    let referenced = collect_referenced_metadata(module);
    for (id, node) in module.metadata_store.iter() {
        if !module.metadata_store.names_of(id).is_empty() {
            continue;
        }
        if matches!(node, crate::ir::metadata::MetadataNode::Placeholder)
            && !referenced.contains(&id.0)
        {
            continue;
        }
        out.push_str(&format!(
            "!{} = {}\n",
            id.0,
            fmt_metadata_node(&module.metadata_store, node)
        ));
    }
    out
}

/// metadata 节点引用：命名节点输出 `!name`（name_of 反查），否则 `!N`。
fn fmt_meta_ref(module: Option<&Module>, id: crate::ir::metadata::MetadataId) -> String {
    match module.and_then(|m| m.metadata_store.name_of(id)) {
        Some(name) => format!("!{name}"),
        None => format!("!{}", id.0),
    }
}

/// 字符串字面量转义（display 输出：`"` → `\"`、`\` → `\\`），保证 parse 可读回。
fn fmt_quoted(s: &str) -> String {
    // 与 lexer 的 StrLit 解码对称：`\n`/`\t`/`\r`/`\0` 必须转义，否则输出
    // 含裸控制字符的文本（自家 lexer 宽容能读回，但违反"严格 LLVM 文本"承诺）。
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            _ => out.push(c),
        }
    }
    out
}

/// 同步范围必须往返保留；未知范围在解析阶段拒绝。
fn fmt_atomic_scope(f: &mut fmt::Formatter<'_>, instruction: &Instruction) -> fmt::Result {
    let info = instruction
        .atomic_info()
        .map_err(|_| fmt::Error)?
        .ok_or(fmt::Error)?;
    if info.scope == crate::SynchronizationScope::SingleThread {
        write!(f, " syncscope(\"singlethread\")")?;
    }
    Ok(())
}

fn fmt_atomic_align(f: &mut fmt::Formatter<'_>, instruction: &Instruction) -> fmt::Result {
    let info = instruction
        .atomic_info()
        .map_err(|_| fmt::Error)?
        .ok_or(fmt::Error)?;
    if let Some(align) = info.align {
        write!(f, ", align {align}")?;
    }
    Ok(())
}

/// 普通内存属性行尾：`, align N`。
fn fmt_mem_attrs(f: &mut fmt::Formatter<'_>, instruction: &Instruction) -> fmt::Result {
    if let Some(Immediate::Uint(align)) = instruction
        .immediates
        .iter()
        // align 1 也输出（第二十九轮:原 >1 跳过致 `load ..., align 1`
        // roundtrip 后 immediates 不等——range.ll）
        .find(|im| matches!(im, Immediate::Uint(a) if *a > 0))
    {
        write!(f, ", align {align}")?;
    }
    Ok(())
}

/// 终结符的文本输出（LLVM 风格；块参数经 `label %t(i32 %v)` 扩展传递）。
///
/// 只经 `TermKind` 判别 + DFG 投影访问器读取（S4-f）——打印是**天生表示感知**的
/// 边界之一，但它依赖的是访问器而不是终结符的存储形态，因此 S4 主体（终结符并入
/// 指令流）不需要再改本文件。
struct TerminatorDisplay<'a> {
    func: &'a Function,
    store: &'a TypeStore,
    module: Option<&'a Module>,
    block: Block,
    names: &'a NameResolver,
}

impl fmt::Display for TerminatorDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dfg = &self.func.dfg;
        let block = self.block;
        let Some(kind) = dfg.term_kind(block) else {
            return Ok(());
        };
        let metadata = dfg.term_metadata(block);
        match kind {
            TermKind::AsmBr => {
                let v = dfg.term_asm_br(block).ok_or(fmt::Error)?;
                write!(
                    f,
                    "    asm_br \"{}\", \"{}\"(",
                    fmt_quoted(self.store.lookup_str(v.constraints)),
                    fmt_quoted(self.store.lookup_str(v.text))
                )?;
                for (i, &arg) in v.inputs.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if let Some(lit) = value_as_literal(self.func, self.store, self.module, arg) {
                        write!(f, "{lit}")?;
                    } else {
                        write!(
                            f,
                            "{} %{}",
                            fmt_llvm_type(self.store, dfg.value_type(arg).ok_or(fmt::Error)?),
                            self.names.value(arg)
                        )?;
                    }
                }
                write!(f, ") to ")?;
                if v.fallthrough {
                    write!(f, "label %{}", self.names.block(v.edges[0].target))?;
                } else {
                    write!(f, "unreachable")?;
                }
                write!(f, " [")?;
                for (i, e) in v.edges.iter().skip(usize::from(v.fallthrough)).enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(
                        f,
                        "\"{}\", label %{}",
                        fmt_quoted(self.store.lookup_str(e.name)),
                        self.names.block(e.target)
                    )?;
                }
                write!(f, "]")?;
                fmt_term_meta(f, metadata, self.module)
            }
            TermKind::Return => {
                let values = dfg.term_return_values(block).unwrap_or(&[]);
                write!(f, "    ret ")?;
                match values.first() {
                    None => write!(f, "void")?,
                    Some(v) => match value_as_literal(self.func, self.store, self.module, *v) {
                        Some(lit) => write!(f, "{}", lit)?,
                        None => match dfg.value_type(*v) {
                            Some(ty) => write!(
                                f,
                                "{} %{}",
                                fmt_llvm_type(self.store, ty),
                                self.names.value(*v)
                            )?,
                            None => write!(f, "%{}", self.names.value(*v))?,
                        },
                    },
                }
                fmt_term_meta(f, metadata, self.module)?;
                Ok(())
            }
            TermKind::Jump => {
                let (target, _args) = dfg.term_jump(block).expect("Jump 投影");
                write!(f, "    br label %{}", self.names.block(target))?;
                fmt_term_meta(f, metadata, self.module)?;
                Ok(())
            }
            TermKind::Branch => {
                let (cond, then_block, _then_args, else_block, _else_args) =
                    dfg.term_branch(block).expect("Branch 投影");
                write!(f, "  br ")?;
                // cond 可能是内联常量（iconst 指令行被跳过），需字面量内联；
                // 类型用真实类型而非硬编码 i1（builder 允许整数当条件）
                match value_as_literal(self.func, self.store, self.module, cond) {
                    Some(lit) => write!(f, "{}", lit)?,
                    None => match dfg.value_type(cond) {
                        Some(ty) => write!(
                            f,
                            "{} %{}",
                            fmt_llvm_type(self.store, ty),
                            self.names.value(cond)
                        )?,
                        None => write!(f, "%{}", self.names.value(cond))?,
                    },
                }
                write!(f, ", label %{}", self.names.block(then_block))?;
                write!(f, ", label %{}", self.names.block(else_block))?;
                fmt_term_meta(f, metadata, self.module)?;
                Ok(())
            }
            TermKind::Switch => {
                let view = dfg.term_switch(block).expect("Switch 投影");
                let discriminant = view.discriminant;
                let default_block = view.default_block;
                write!(f, "    switch ")?;
                match value_as_literal(self.func, self.store, self.module, discriminant) {
                    Some(lit) => write!(f, "{}", lit)?,
                    None => match dfg.value_type(discriminant) {
                        Some(ty) => write!(
                            f,
                            "{} %{}",
                            fmt_llvm_type(self.store, ty),
                            self.names.value(discriminant)
                        )?,
                        None => write!(f, "%{}", self.names.value(discriminant))?,
                    },
                }
                write!(f, ", label %{}", self.names.block(default_block))?;
                write!(f, " [")?;
                // case 值类型跟随 discriminant（LLVM：`switch i64 %x, ... [ i64 1, ... ]`）
                let case_ty = dfg.value_type(discriminant);
                let case_ty_str = case_ty.map(|t| fmt_llvm_type(self.store, t));
                for (i, case) in view.cases.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    let blk = self.names.block(case.target);
                    match &case_ty_str {
                        Some(ty) => write!(f, "{ty} {}, label %{}", case.value, blk)?,
                        None => write!(f, "i32 {}, label %{}", case.value, blk)?,
                    }
                }
                write!(f, " ]")?;
                fmt_term_meta(f, metadata, self.module)?;
                Ok(())
            }
            TermKind::Unreachable => write!(f, "    unreachable"),
            TermKind::Invoke => {
                let (callee, args, ret_ty, normal_block, normal_args, unwind_block, _unwind_args) =
                    dfg.term_invoke(block).expect("Invoke 投影");
                // invoke <retty> @callee(args) to label %ok unwind label %pad；
                // `%r = invoke`：normal_args[0] 即返回值绑定名
                if let Some(&retv) = normal_args.first()
                    && ret_ty != TypeId::VOID
                {
                    write!(f, "    %{} = invoke ", self.names.value(retv))?;
                } else {
                    write!(f, "    invoke ")?;
                }
                if ret_ty != TypeId::VOID {
                    write!(f, "{} ", fmt_llvm_type(self.store, ret_ty))?;
                } else {
                    write!(f, "void ")?;
                }
                match self.module {
                    Some(m) => {
                        let n = &m.get_function(callee).name;
                        // Local callee 占位(名字以 % 开头——间接调用,第二十九轮)
                        if n.starts_with('%') {
                            write!(f, "{n}")?;
                        } else {
                            write!(f, "@{n}")?;
                        }
                    }
                    None => write!(f, "@f{}", callee.0)?,
                }
                write!(f, "(")?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    match value_as_literal(self.func, self.store, self.module, *arg) {
                        Some(lit) => write!(f, "{lit}")?,
                        None => match dfg.value_type(*arg) {
                            Some(ty) => write!(
                                f,
                                "{} %{}",
                                fmt_llvm_type(self.store, ty),
                                self.names.value(*arg)
                            )?,
                            None => write!(f, "%{}", self.names.value(*arg))?,
                        },
                    }
                }
                write!(f, ") to label %{}", self.names.block(normal_block))?;
                write!(f, " unwind label %{}", self.names.block(unwind_block))?;
                fmt_term_meta(f, metadata, self.module)?;
                Ok(())
            }
            TermKind::Resume => {
                let value = dfg.term_resume_value(block).expect("Resume 投影");
                // resume <ty> %l
                write!(f, "    resume ")?;
                match value_as_literal(self.func, self.store, self.module, value) {
                    Some(lit) => write!(f, "{}", lit)?,
                    None => match dfg.value_type(value) {
                        Some(ty) => write!(
                            f,
                            "{} %{}",
                            fmt_llvm_type(self.store, ty),
                            self.names.value(value)
                        )?,
                        None => write!(f, "%{}", self.names.value(value))?,
                    },
                }
                fmt_term_meta(f, metadata, self.module)?;
                Ok(())
            }
        }
    }
}

/// 终结符尾 metadata 附加（LLVM：`ret i32 %x, !range !0` / `br ..., !prof !1`）。
fn fmt_term_meta(
    f: &mut fmt::Formatter<'_>,
    metadata: &[crate::ir::metadata::AttachedMetadata],
    module: Option<&Module>,
) -> fmt::Result {
    for am in metadata {
        write!(f, ", !{} {}", am.kind.name(), fmt_meta_ref(module, am.node))?;
    }
    Ok(())
}

/// phi 入边值的裸格式（不带类型前缀，类型由 phi 头给出）：
/// `[ 0, %entry ]` / `[ %b, %loop ]` / `[ undef, %l ]`。
fn fmt_call_attrs(
    f: &mut fmt::Formatter<'_>,
    attrs: crate::ir::function::FunctionAttributes,
) -> fmt::Result {
    for (flag, name) in [
        (
            crate::ir::function::FunctionAttributes::NO_UNWIND,
            "nounwind",
        ),
        (
            crate::ir::function::FunctionAttributes::INLINE_NEVER,
            "noinline",
        ),
        (
            crate::ir::function::FunctionAttributes::INLINE_ALWAYS,
            "alwaysinline",
        ),
        (
            crate::ir::function::FunctionAttributes::NO_RECURSE,
            "norecurse",
        ),
        (crate::ir::function::FunctionAttributes::OPT_NONE, "optnone"),
    ] {
        if attrs.contains(flag) {
            write!(f, " {name}")?;
        }
    }
    Ok(())
}

fn fmt_param_attrs(pa: &crate::ir::function::ParamAttributes, store: &TypeStore) -> String {
    let mut out = String::new();
    for (on, name) in [
        (pa.signext, "signext"),
        (pa.zeroext, "zeroext"),
        (pa.noalias, "noalias"),
        (pa.noundef, "noundef"),
        (pa.readonly, "readonly"),
        (pa.writeonly, "writeonly"),
        (pa.nonnull, "nonnull"),
        (pa.nocapture, "nocapture"),
        (pa.inreg, "inreg"),
        (pa.consecutive, "consecutive"),
    ] {
        if on {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(name);
        }
    }
    for attr in [
        pa.byval
            .map(|ty| format!("byval({})", fmt_llvm_type(store, ty))),
        pa.sret
            .map(|ty| format!("sret({})", fmt_llvm_type(store, ty))),
        (pa.align != 0).then(|| format!("align {}", pa.align)),
    ]
    .into_iter()
    .flatten()
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&attr);
    }
    for extra in &pa.extra {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(extra.as_str());
    }
    out
}

fn fmt_operand_llvm(d: &InstDisplay<'_>, v: Value) -> String {
    match value_as_literal(d.func, d.store, d.module, v) {
        Some(lit) => lit.to_string(),
        None => format!("%{}", d.names.value(v)),
    }
}

/// LLVM 文本语法只写一次类型的二元/比较指令：`add i32 %a, %b`、
/// `icmp slt i32 %a, %b`（`select`/`store`/`call` 等按各自语法重复类型，不在此列）。
///
/// 集合对应 parser 的 `BinaryOp`/`CompareOp` 规则（第二操作数类型由第一推导）。
/// 向量 `Vadd`/`Vsub`/`Vmul` 的文本名就是 `add`/`sub`/`mul`，同样走 `BinaryOps`；
/// `Vdiv` 的文本名 `div` 不在 LLVM/`BinaryOp` 集合里，走通用类型化操作数规则。
fn is_llvm_single_typed_binop(opcode: &Opcode) -> bool {
    matches!(
        opcode,
        Opcode::Iadd
            | Opcode::Isub
            | Opcode::Imul
            | Opcode::Udiv
            | Opcode::Sdiv
            | Opcode::Urem
            | Opcode::Srem
            | Opcode::Fadd
            | Opcode::Fsub
            | Opcode::Fmul
            | Opcode::Fdiv
            | Opcode::Frem
            | Opcode::Band
            | Opcode::Bor
            | Opcode::Bxor
            | Opcode::Ishl
            | Opcode::Ushr
            | Opcode::Sshr
            | Opcode::Icmp
            | Opcode::Fcmp
            | Opcode::Vadd
            | Opcode::Vsub
            | Opcode::Vmul
    )
}

fn rmw_op_name(im: Option<&Immediate>) -> String {
    match im.and_then(|i| i.as_u64()) {
        Some(0) => "xchg".into(),
        Some(1) => "add".into(),
        Some(2) => "sub".into(),
        Some(3) => "and".into(),
        Some(4) => "nand".into(),
        Some(5) => "or".into(),
        Some(6) => "xor".into(),
        Some(7) => "max".into(),
        Some(8) => "min".into(),
        Some(9) => "umax".into(),
        Some(10) => "umin".into(),
        Some(11) => "fadd".into(),
        Some(12) => "fsub".into(),
        _ => "add".into(),
    }
}

fn ordering_name(im: Option<&Immediate>) -> String {
    match im.and_then(|i| i.as_u64()) {
        Some(1) => "unordered".into(),
        Some(2) => "monotonic".into(),
        Some(3) => "acquire".into(),
        Some(4) => "release".into(),
        Some(5) => "acq_rel".into(),
        Some(6) => "seq_cst".into(),
        _ => "seq_cst".into(),
    }
}

fn fmt_phi_value(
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
    let crate::ValueDef::Inst(inst, _) = def else {
        return write!(f, "%{}", names.value(v));
    };
    let Some(inst_data) = func.dfg.inst_data_opt(*inst) else {
        return write!(f, "%{}", names.value(v));
    };
    match inst_data.opcode {
        crate::Opcode::Iconst => {
            if let Some(crate::Immediate::Const(cid)) = inst_data.immediates.first()
                && let Some(v) = func.constants.bits(*cid)
            {
                write!(f, "{}", fmt_int_const(v.bits as i128, v.width))
            } else {
                write!(f, "undef")
            }
        }
        crate::Opcode::Fconst => {
            if let Some(crate::Immediate::Const(cid)) = inst_data.immediates.first()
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
                    Some(crate::ir::types::TypeEntry::Float { fmt: FloatFmt::F16 }) => {
                        write!(f, "0xH{:04x}", bv.bits as u16)
                    }
                    Some(crate::ir::types::TypeEntry::Float {
                        fmt: FloatFmt::BF16,
                    }) => write!(f, "0xR{:04x}", bv.bits as u16),
                    Some(crate::ir::types::TypeEntry::Float { fmt: FloatFmt::F32 }) => {
                        write!(f, "0x{:08x}", bv.bits as u32)
                    }
                    _ => write!(f, "0x{:016x}", bv.bits),
                }
            } else {
                write!(f, "undef")
            }
        }
        crate::Opcode::Undef => write!(f, "undef"),
        crate::Opcode::Poison => write!(f, "poison"),
        _ => write!(f, "%{}", names.value(v)),
    }
}

// ============================================================
// Immediate Display
// ============================================================

// ============================================================
// Debug Display for DFG
// ============================================================

impl fmt::Display for DataFlowGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "DFG: {} values, {} insts, {} blocks",
            self.value_count(),
            self.inst_count(),
            self.block_count()
        )?;

        writeln!(f, "Values:")?;
        for (v, vd) in self.values() {
            let def_str = match vd.def {
                ValueDef::Inst(i, idx) => format!("inst {}.{}", i, idx),
                ValueDef::Param(b, idx) => format!("block {} param {}", b, idx),
                ValueDef::AggConst(id) => format!("agg const {id:?}"),
                ValueDef::UndefNamed(id) => format!("undef named {}", id.0),
            };
            writeln!(f, "  {} = {} : t{}", v, def_str, vd.ty.0)?;
        }
        Ok(())
    }
}

/// LLVM 风格的类型文本（display 专用）：匿名 struct 输出 `{i32, i64}`、
/// 地址空间 0 指针输出 `ptr`——与 grammar 的 ValueType 规则对称。
/// 命名 struct / 非零地址空间指针 / 函数类型无 LLVM 文本形式，回退
/// [`TypeStore::fmt_type`]（parser 读不回，属已知限制）。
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
fn fmt_agg_scalar(
    store: &TypeStore,
    pool: &crate::ir::constant::ConstantPool,
    ety: TypeId,
    cid: crate::ConstId,
) -> String {
    // **按元素类型分派**：合并后的位值通道不记"整数/浮点"，区分只能靠元素类型。
    // 位宽也优先取元素类型的（池条目可能来自别处，如 `zeroinitializer` 展开出的 0
    // 记在 i8 上，照池宽度打印会让文本与聚合类型不一致 ⇒ 往返漂移，实测 unnamed.ll）。
    let Some(bv) = pool.bits(cid) else {
        return format!("{} undef", fmt_llvm_type(store, ety));
    };
    match store.entry_opt(ety) {
        Some(crate::ir::types::TypeEntry::Float { fmt }) => match *fmt {
            FloatFmt::F16 => format!("half 0xH{:04x}", bv.bits as u16),
            FloatFmt::F32 => format!("float {}", fmt_f32_literal(f32::from_bits(bv.bits as u32))),
            FloatFmt::F64 => format!("double {}", fmt_f64_literal(f64::from_bits(bv.bits as u64))),
            other => format!("f{} 0x{:x}", other.total_bits(), bv.bits),
        },
        Some(crate::ir::types::TypeEntry::Int { bits }) => {
            format!("i{bits} {}", fmt_int_const(bv.bits as i128, *bits))
        }
        _ => format!("i{} {}", bv.width, fmt_int_const(bv.bits as i128, bv.width)),
    }
}

/// 聚合常量池还原为 LLVM 聚合字面量文本（3.1：`[i32 1, i32 2]` / `{ i32 1, i64 2 }` 递归）。
fn fmt_agg_const(
    store: &TypeStore,
    pool: &crate::ir::constant::ConstantPool,
    id: crate::ConstId,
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
                .unwrap_or(crate::TypeId::I32);
            // 子句柄可能是标量（Bits/Big）或嵌套聚合（Agg）——按 tag 自行分派。
            match pool.get(*c) {
                Some(crate::ir::constant::ConstEntry::Agg(_)) => format!(
                    "{} {}",
                    fmt_llvm_type(store, ety),
                    fmt_agg_const(store, pool, *c)
                ),
                _ => fmt_agg_scalar(store, pool, ety, *c),
            }
        })
        .collect();
    match store.entry_opt(agg.ty) {
        Some(crate::ir::types::TypeEntry::Struct { is_packed, .. }) if *is_packed => {
            format!("<{{ {} }}>", inner.join(", "))
        }
        Some(crate::ir::types::TypeEntry::Struct { .. }) => format!("{{ {} }}", inner.join(", ")),
        _ => format!("[{}]", inner.join(", ")),
    }
}

/// 收集所有**被引用**的 metadata 节点 id：节点内部引用（含 `Field` 嵌套）、
/// 命名节点内容、以及函数/全局/别名/指令上的挂载（`AttachedMetadata.node`）。
///
/// 用途见 `Display for Module` 里 metadata 段的注释：无人引用的空占位节点不打印。
pub(crate) fn collect_referenced_metadata(module: &Module) -> std::collections::HashSet<u32> {
    use crate::ir::metadata::{MetadataNode, MetadataValue};
    use std::collections::HashSet;

    fn walk_val(v: &MetadataValue, out: &mut HashSet<u32>) {
        match v {
            MetadataValue::Node(id) => {
                out.insert(id.0);
            }
            MetadataValue::Field(_, inner) => walk_val(inner, out),
            _ => {}
        }
    }
    fn walk_node(node: &MetadataNode, out: &mut HashSet<u32>) {
        match node {
            MetadataNode::Leaf(v) => walk_val(v, out),
            MetadataNode::Tuple(vals) => {
                for v in vals {
                    walk_val(v, out);
                }
            }
            MetadataNode::Named { ops, .. } => {
                for v in ops {
                    walk_val(v, out);
                }
            }
            MetadataNode::Placeholder => {}
        }
    }

    let mut out: HashSet<u32> = HashSet::new();
    for (_, node) in module.metadata_store.iter() {
        walk_node(node, &mut out);
    }
    for func in module.iter_functions() {
        for m in func.metadata() {
            out.insert(m.node.0);
        }
        for (_, data) in func.dfg.insts() {
            for m in &data.metadata {
                out.insert(m.node.0);
            }
        }
    }
    for (_, g) in module.iter_globals() {
        for m in g.metadata() {
            out.insert(m.node.0);
        }
    }
    for a in module.iter_global_aliases() {
        for m in a.metadata() {
            out.insert(m.node.0);
        }
    }
    out
}

/// 按元素类型+端序把单个 lane 的字节格式化为文本（vconst lane 输出）。
fn fmt_vconst_lane(
    store: &TypeStore,
    elem: TypeId,
    chunk: &[u8],
    endian: crate::Endianness,
) -> String {
    let le: Vec<u8> = match endian {
        crate::Endianness::Little => chunk.to_vec(),
        crate::Endianness::Big => chunk.iter().rev().copied().collect(),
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

/// metadata 节点序列化：`!{...}` / `!named(...)`。
pub(crate) fn fmt_metadata_node(
    store: &crate::ir::metadata::MetadataStore,
    node: &crate::ir::metadata::MetadataNode,
) -> String {
    use crate::ir::metadata::MetadataNode;
    match node {
        MetadataNode::Tuple(vals) => format!("!{{{}}}", fmt_metadata_vals(store, vals)),
        MetadataNode::Named {
            name,
            ops,
            distinct,
        } => {
            format!(
                "{}{}{}({})",
                if *distinct { "distinct " } else { "" },
                "!",
                name,
                fmt_metadata_vals(store, ops)
            )
        }
        MetadataNode::Leaf(v) => fmt_metadata_val(store, v),
        // 空洞占位（被引用时才会走到这里）：打印成空 tuple，reparse 得到 `!N = !{}`
        MetadataNode::Placeholder => "!{}".to_string(),
    }
}

fn fmt_metadata_vals(
    store: &crate::ir::metadata::MetadataStore,
    vals: &smallvec::SmallVec<[crate::ir::metadata::MetadataValue; 4]>,
) -> String {
    vals.iter()
        .map(|v| fmt_metadata_val(store, v))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_metadata_val(
    store: &crate::ir::metadata::MetadataStore,
    v: &crate::ir::metadata::MetadataValue,
) -> String {
    use crate::ir::metadata::MetadataValue;
    match v {
        MetadataValue::String(s) => format!("\"{}\"", fmt_quoted(s)),
        MetadataValue::Uint(n) => n.to_string(),
        MetadataValue::Int(n) => n.to_string(),
        MetadataValue::IntBig(b) => b.to_string(),
        MetadataValue::Float(bits) => f64::from_bits(*bits).to_string(),
        MetadataValue::Null => "null".to_string(),
        // key:value 字段——还原 `key: value`（display roundtrip 与 DI 校验）
        MetadataValue::Field(k, inner) => {
            format!("{}: {}", k.as_str(), fmt_metadata_val(store, inner))
        }
        MetadataValue::Node(id) => {
            // 引用：命名节点输出 `!name`（name_of 反查），否则 `!N`；
            // node 是 Leaf 时内联（如 !{!DILocation(...)} 的引用保持 !N）
            match store.name_of(*id) {
                Some(name) => format!("!{name}"),
                None => format!("!{}", id.0),
            }
        }
    }
}

/// 类型的字节数；越界 `TypeId` ⇒ 0（display 是诊断路径，不许 panic）。
///
/// `TypeStore::size_bytes` 等查询走 fail-closed 索引（IR 良好时的快路径），
/// 所以容忍坏 IR 的调用方必须先用 `contains_type` 探一下。
fn size_bytes_or_zero(store: &TypeStore, ty: TypeId) -> u32 {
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

/// 若 Value 由常量/undef/poison 指令定义，返回 LLVM 字面量文本
/// （`i32 42`/`undef`/`poison`）；否则 None（正常值，用 %name）。
/// display 遍历指令时跳过这些"值定义"指令行，使用处内联。
fn value_as_literal(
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
        return Some(crate::ImmStr::from(format!(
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
                Some(crate::ir::types::TypeEntry::Vector { .. })
                    | Some(crate::ir::types::TypeEntry::ScalableVector { .. })
            ) {
                return Some(ImmStr::from(format!(
                    "{} zeroinitializer",
                    fmt_llvm_type(store, vty)
                )));
            }
            // ptr 类型的常量：零 → `ptr null`；非零 → `ptr {val}`（LLVM 15+
            // opaque ptr 常量语法——第二十九轮:原输出 `i64 {val}` 丢 PTR 类型,
            // GEP 表达式求值结果 roundtrip 后变 I64）；addrspace(N) 保留
            if let Some(crate::ir::types::TypeEntry::Pointer { addr_space }) = store.entry_opt(vty)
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
                crate::ir::types::TypeEntry::Float { fmt: FloatFmt::F16 } => {
                    format!("0xH{:04x}", bits as u16)
                }
                crate::ir::types::TypeEntry::Float {
                    fmt: FloatFmt::BF16,
                } => format!("0xR{:04x}", bits as u16),
                crate::ir::types::TypeEntry::Float { fmt: FloatFmt::F32 } => {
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
                    if gid.0 == u32::MAX {
                        None
                    } else {
                        module.map(|m| m.get_function(crate::FuncRef(gid.0)).name.to_string())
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
            if func.constants.vector_endian(cid) != Some(crate::Endianness::Little) {
                return None; // 大端走 vconst 扩展指令行
            }
            let data = func.constants.vector(cid)?;
            let ty = func.dfg.value_type(v)?;
            let store_ref = store;
            let &crate::ir::types::TypeEntry::Vector { elem, len } = store_ref.get(ty) else {
                return None;
            };
            // vector of ptr:数字 lane 无法表达——全零内联为 zeroinitializer,
            // 非全零不内联（走指令行 vconst 扩展;第二十九轮）
            if matches!(
                store_ref.get(elem),
                crate::ir::types::TypeEntry::Pointer { .. }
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
                    crate::Endianness::Little,
                ));
            }
            text.push('>');
            Some(ImmStr::from(text))
        }
        _ => None,
    }
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::builder::FunctionBuilder;
    use crate::ir::types::{FunctionSignature, TypeContext};

    /// Helper: build a simple function returning i32 and return its text.
    fn display_simple_func(name: &str) -> String {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new(name, ctx.clone(), sig);
        let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x")]);
        fb.switch_to_block(entry);
        let r = fb.iadd(params[0], params[0]);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        )
    }

    #[test]
    fn display_simple_arithmetic_function() {
        let text = display_simple_func("double");
        // Should contain fn name, param, opcode, ret
        assert!(
            text.contains("define i32 @double(i32 %x)"),
            "expected define header, got: {}",
            text
        );
        assert!(
            text.contains("i32 %x"),
            "expected typed param, got: {}",
            text
        );
        assert!(
            text.contains("add i32 %x, %x"),
            "expected add opcode, got: {}",
            text
        );
        assert!(
            text.contains("ret"),
            "expected ret terminator, got: {}",
            text
        );
    }

    #[test]
    fn display_value_type_annotation() {
        let text = display_simple_func("typed");
        // Values should have type annotations: "v2: i32 = iadd"
        assert!(
            text.contains("= add i32"),
            "expected LLVM instruction, got: {}",
            text
        );
    }

    #[test]
    fn display_block_has_label() {
        let text = display_simple_func("blocks");
        // Block should have a label and colon
        assert!(text.contains(":"), "expected block colon, got: {}", text);
        // Should have indentation for instructions
        assert!(text.contains("    "), "expected indentation, got: {}", text);
    }

    #[test]
    fn display_function_with_branch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(ctx.i32_ty(), "c")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "c")]);
        let then_blk = fb.create_block();
        let else_blk = fb.create_block();
        fb.switch_to_block(entry);
        fb.branch(params[0], then_blk, &[], else_blk, &[]);
        fb.switch_to_block(then_blk);
        let v1 = fb.constant(1i32);
        fb.ret(&[v1]);
        fb.switch_to_block(else_blk);
        let v2 = fb.constant(0i32);
        fb.ret(&[v2]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(text.contains("br "), "expected br, got: {}", text);
        assert!(
            text.contains("br i32 %c, label %b1, label %b2"),
            "expected branch, got: {}",
            text
        );
    }

    #[test]
    fn display_dfg_debug() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");
        let text = format!("{}", func.dfg);
        assert!(text.contains("DFG:"), "expected DFG header, got: {}", text);
        assert!(text.contains("values"), "expected values, got: {}", text);
        assert!(text.contains("insts"), "expected insts, got: {}", text);
        assert!(text.contains("blocks"), "expected blocks, got: {}", text);
    }

    #[test]
    fn display_terminator_switch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(ctx.i32_ty(), "c")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "c")]);
        let default_blk = fb.create_block();
        let case1_blk = fb.create_block();
        fb.switch_to_block(entry);
        fb.switch(params[0], default_blk, &[(1, case1_blk, &[])]);
        fb.switch_to_block(default_blk);
        let v = fb.constant(0i32);
        fb.ret(&[v]);
        fb.switch_to_block(case1_blk);
        let v1 = fb.constant(1i32);
        fb.ret(&[v1]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(text.contains("switch"), "expected switch, got: {}", text);
        assert!(
            text.contains("switch i32 %c, label %b1"),
            "expected switch header, got: {}",
            text
        );
    }

    #[test]
    fn display_terminator_return_void() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        fb.ret(&[]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(text.contains("ret"), "expected ret, got: {}", text);
    }

    #[test]
    fn display_terminator_jump() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        let target = fb.create_block();
        fb.switch_to_block(entry);
        fb.jump(target, &[]);
        fb.switch_to_block(target);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("br label"),
            "expected br label, got: {}",
            text
        );
    }

    #[test]
    fn display_terminator_unreachable() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        fb.unreachable();
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("unreachable"),
            "expected unreachable, got: {}",
            text
        );
    }

    #[test]
    fn display_function_signature_with_return_types() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(
            &[(ctx.i32_ty(), "a"), (ctx.f64_ty(), "b")],
            &[ctx.i32_ty(), ctx.f64_ty()],
        );
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _params) =
            fb.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::F64, "b")]);
        fb.switch_to_block(entry);
        let v = fb.constant(2i32);
        let fv = fb.constant(1.0f64);
        fb.ret(&[v, fv]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("define i32 @test(i32 %a, double %b)"),
            "expected define header with params, got: {}",
            text
        );
        assert!(
            text.contains("i32 %a, double %b"),
            "expected typed params, got: {}",
            text
        );
        assert!(text.contains("ret"), "expected ret, got: {}", text);
    }

    #[test]
    fn display_param_names_bound() {
        // create_block_with_params 的参数名现在绑定到参数 value → 块参数显示 %x
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
        let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x")]);
        fb.switch_to_block(entry);
        let r = fb.iadd(params[0], params[0]);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("define i32 @f(i32 %x)"),
            "param value should bind to its name, got: {}",
            text
        );
        assert!(
            text.contains("add i32 %x, %x"),
            "param name used in operands, got: {}",
            text
        );
        assert!(
            text.contains("ret i32 %"),
            "ret should use % name, got: {}",
            text
        );
    }

    #[test]
    fn display_unnamed_values_get_indexed_names() {
        // 不绑定的值自动编号（%v{index}），唯一且带 % 前缀
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let a = fb.constant(1i32);
        let b = fb.constant(2i32);
        let r = fb.iadd(a, b);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("%v"),
            "unnamed values get %v names, got: {}",
            text
        );
        // %v 前缀（LLVM 合法），不是裸 v
        assert!(!text.contains("iadd v"), "no bare v names, got: {}", text);
    }

    #[test]
    fn display_disambiguates_duplicate_names() {
        // 两个值绑定同名 → display 消歧为 %x / %x_1（SSA 唯一）
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
        let (entry, params) = fb.create_block_with_params(&[(TypeId::I32, "x")]);
        fb.switch_to_block(entry);
        let a = fb.iadd(params[0], params[0]);
        fb.bind_name(a, "x"); // 与参数同名 → 消歧 %x / %x_1
        let r = fb.iadd(a, a);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("%x_1 = add i32 %x, %x"),
            "duplicate names disambiguated, got: {}",
            text
        );
        assert!(
            text.contains("ret i32 %"),
            "result uses name, got: {}",
            text
        );
    }

    #[test]
    fn bind_name_overwrites() {
        // bind_name 可覆盖更新（同名重绑）
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let x = fb.constant(1i32);
        let a = fb.iadd(x, x);
        fb.bind_name(a, "first");
        fb.bind_name(a, "second");
        let r = fb.iadd(a, a);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("%second"),
            "bind_name overwrites, got: {}",
            text
        );
        assert!(!text.contains("%first"), "old name gone, got: {}", text);
    }

    #[test]
    fn bind_block_name_shows_label() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("f", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.bind_block_name(entry, "entry");
        fb.switch_to_block(entry);
        let r = fb.constant(1i32);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");
        // 取一次读锁后整棵树无锁查询（v3 S3 读路径纪律）
        let store = func.types.borrow();
        let text = format!(
            "{}",
            FunctionDisplay {
                func: &func,
                store: &store,
                module: None,
            }
        );
        assert!(
            text.contains("\"entry\":"),
            "block name shown, got: {}",
            text
        );
    }
}

// ============================================================
// LLVM 字面量内联（round-trip：iconst/undef/poison 作操作数输出）
// ============================================================
