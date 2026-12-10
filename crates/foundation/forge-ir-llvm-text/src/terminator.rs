//! 终结符文本：ret/br/switch/invoke/asm_br 等。

use crate::attrs::fmt_term_meta;
use crate::consts::value_as_literal;
use crate::quote::fmt_quoted;
use crate::typefmt::{NameResolver, fmt_llvm_type};
use forge_ir::entity::{Block, TypeId};
use forge_ir::ir::function::{Function, Module};
use forge_ir::ir::terminator::TermKind;
use forge_ir::ir::types::TypeStore;
use std::fmt;

/// 终结符的文本输出（LLVM 风格；块参数经 `label %t(i32 %v)` 扩展传递）。
///
/// 只经 `TermKind` 判别 + DFG 投影访问器读取（S4-f）——打印是**天生表示感知**的
/// 边界之一，但它依赖的是访问器而不是终结符的存储形态，因此 S4 主体（终结符并入
/// 指令流）不需要再改本文件。
pub(crate) struct TerminatorDisplay<'a> {
    pub(crate) func: &'a Function,
    pub(crate) store: &'a TypeStore,
    pub(crate) module: Option<&'a Module>,
    pub(crate) block: Block,
    pub(crate) names: &'a NameResolver,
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
                    None => write!(f, "@f{}", callee.index())?,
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
