//! 基本块文本：标签、phi、指令与终结符。

use crate::consts::fmt_phi_value;
use crate::insts::InstDisplay;
use crate::quote::fmt_quoted;
use crate::terminator::TerminatorDisplay;
use crate::typefmt::{NameResolver, fmt_llvm_type};
use forge_ir::entity::Block;
use forge_ir::ir::function::{Function, Module};
use forge_ir::ir::types::TypeStore;
use std::fmt;

pub(crate) struct BlockDisplay<'a> {
    pub(crate) func: &'a Function,
    pub(crate) store: &'a TypeStore,
    pub(crate) module: Option<&'a Module>,
    pub(crate) block: Block,
    pub(crate) names: &'a NameResolver,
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
                preds.sort_by_key(|b| b.index());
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
