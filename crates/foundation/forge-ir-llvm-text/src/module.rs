//! 模块级 LLVM 文本：头、全局变量、类型定义、metadata 段。

use crate::function::FunctionDisplay;
use crate::global_init;
use crate::metadata::{collect_referenced_metadata, fmt_meta_ref, fmt_metadata_node};
use crate::quote::fmt_quoted;
use crate::typefmt::fmt_llvm_type;
use forge_ir::ir::function::Module;
use std::fmt;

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
            let cd = self.get_comdat(forge_ir::ir::symbol::ComdatId(i as u32));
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
                    if model == forge_ir::TlsModel::GeneralDynamic {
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
                forge_ir::ir::symbol::Linkage::Private => "private ",
                forge_ir::ir::symbol::Linkage::Internal => "internal ",
                forge_ir::ir::symbol::Linkage::WeakAny => "weak ",
                forge_ir::ir::symbol::Linkage::WeakODR => "weak_odr ",
                forge_ir::ir::symbol::Linkage::LinkOnceAny => "linkonce ",
                forge_ir::ir::symbol::Linkage::LinkOnceODR => "linkonce_odr ",
                forge_ir::ir::symbol::Linkage::Appending => "appending ",
                forge_ir::ir::symbol::Linkage::AvailableExternally => "available_externally ",
                forge_ir::ir::symbol::Linkage::Common => "common ",
                _ => "",
            };
            let dll = match gv.symbol.dll_storage_class {
                forge_ir::ir::symbol::DllStorageClass::DllImport => "dllimport ",
                forge_ir::ir::symbol::DllStorageClass::DllExport => "dllexport ",
                _ => "",
            };
            let vis = match gv.symbol.visibility {
                forge_ir::ir::symbol::Visibility::Hidden => "hidden ",
                forge_ir::ir::symbol::Visibility::Protected => "protected ",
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
            for am in gv.metadata() {
                let mref = fmt_meta_ref(Some(self.0), am.node);
                write!(f, ", !{} {mref}", am.kind.name())?;
            }
            writeln!(f)?;
        }
        // 模块级别名：@a = [internal] alias <ty>, <aliasee>
        for a in self.iter_global_aliases() {
            let link = match a.linkage {
                forge_ir::ir::symbol::Linkage::Internal => "internal ",
                forge_ir::ir::symbol::Linkage::Private => "private ",
                forge_ir::ir::symbol::Linkage::WeakAny => "weak ",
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
            for am in a.metadata() {
                let mref = fmt_meta_ref(Some(self.0), am.node);
                write!(f, ", !{} {mref}", am.kind.name())?;
            }
            writeln!(f)?;
        }
        // LLVM 类型定义：`%struct.X = type { ... }`
        let types = &store;
        for (name, tid) in types.named_structs() {
            if let Some(forge_ir::ir::types::TypeEntry::Struct {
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
            if matches!(node, forge_ir::ir::metadata::MetadataNode::Placeholder)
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
