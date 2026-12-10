//! 函数级 LLVM 文本：define/declare 头、属性与块序列。

use crate::blocks::BlockDisplay;
use crate::metadata::fmt_meta_ref;
use crate::quote::fmt_quoted;
use crate::typefmt::{NameResolver, fmt_llvm_type};
use forge_ir::entity::Value;
use forge_ir::ir::function::{Function, Module};
use forge_ir::ir::types::TypeStore;
use std::fmt;

pub(crate) struct FunctionDisplay<'a> {
    pub(crate) func: &'a Function,
    /// 取一次读锁后传下来的存储（见 TypeContext 的「读路径纪律」）——
    /// 下游全部无锁查询，且**拿不到写锁**（display 只读）。
    pub(crate) store: &'a TypeStore,
    pub(crate) module: Option<&'a Module>,
}

/// 单函数 IR 文本（诊断用）：用函数自身的 TypeContext（与 Module Display 同款
/// 格式；module 上下文省略——元数据名回退为数值 id）。forge-rustc 的
/// FORGE_TRACE_IR 用它 dump 降级产物，核对 StackAddr/Store 槽偏移。
pub(crate) fn function_to_string(func: &Function) -> String {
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
                forge_ir::ir::function::FunctionAttributes::NO_UNWIND,
                "nounwind",
            ),
            (
                forge_ir::ir::function::FunctionAttributes::INLINE_NEVER,
                "noinline",
            ),
            (
                forge_ir::ir::function::FunctionAttributes::INLINE_ALWAYS,
                "alwaysinline",
            ),
            (
                forge_ir::ir::function::FunctionAttributes::NO_RECURSE,
                "norecurse",
            ),
            (
                forge_ir::ir::function::FunctionAttributes::OPT_NONE,
                "optnone",
            ),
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
        use forge_ir::ir::symbol::Linkage;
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
            for am in func.metadata() {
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
        for am in func.metadata() {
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
