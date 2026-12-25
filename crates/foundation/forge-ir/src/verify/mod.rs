//! IR 验证器 — 检查 SSA 属性、类型一致性、CFG 完整性。

use crate::Immediate;
use crate::entity::map::SecondaryMap;
use crate::entity::*;
use crate::ir::dfg::{DataFlowGraph, Instruction, ValueDef};
use crate::ir::function::Function;
use crate::ir::opcode::{ConvertRule, Opcode, TypeClass, TypeRule, WidthRule};
use crate::ir::terminator::TermKind;
use crate::ir::types::TypeStore;
use crate::ir::types::{TypeContext, TypeEntry};
use std::collections::HashSet;

// ============================================================
// Verifier
// ============================================================

mod cfg_ssa;
mod errors;
#[cfg(test)]
mod tests;
mod types;

use errors::conversion_expectation;
pub use errors::{VerifyError, VerifySeverity};

pub struct Verifier {
    pub errors: Vec<VerifyError>,
    ctx: Option<TypeContext>,
}

impl Verifier {
    pub fn new() -> Self {
        Self {
            errors: Vec::new(),
            ctx: None,
        }
    }

    pub fn with_ctx(ctx: TypeContext) -> Self {
        Self {
            errors: Vec::new(),
            ctx: Some(ctx),
        }
    }

    fn bool_ty(&self) -> TypeId {
        self.ctx.as_ref().map(|c| c.bool_ty()).unwrap_or(TypeId(1))
    }

    /// 验证函数。
    pub fn verify(&mut self, func: &Function) -> Result<(), Vec<VerifyError>> {
        self.errors.clear();

        self.check_entry(func);
        if !self.errors.is_empty() {
            return Err(self.errors.clone());
        }

        // **一次读锁**（v3 S3 读路径纪律）：类型查询全部用这个 `&TypeStore`，
        // 不随 IR 规模增长地重复取锁。校验器全程只读（本文件没有 `borrow_mut`）
        // ⇒ 读锁存活期间不可能去 intern，也就不可能 `RwLock` 自锁死。
        // `ctx` 先 clone（Arc，O(1)）再取锁：守卫借用的是这个**局部**，不是 `self`，
        // 因此下面仍可调 `&mut self` 的检查函数。
        let ctx = self.ctx.clone();
        let store_guard = ctx.as_ref().map(|c| c.borrow());
        let types: Option<&TypeStore> = store_guard.as_deref();
        // 先验证布局，避免后面的类型检查在递归类型或零对齐上崩溃。
        if let Some(store) = types
            && let Err(error) = store.validate_layouts()
        {
            self.errors.push(VerifyError::InvalidLayout {
                detail: error.to_string(),
            });
            return Err(self.errors.clone());
        }

        self.check_operand_counts(&func.dfg);
        self.check_types(&func.dfg, types);
        self.check_uses(&func.dfg);
        self.check_use_lists(func);
        self.check_terminators(&func.dfg);
        self.check_reachability(func);
        self.check_value_defs(func);
        self.check_dominance(func);
        self.check_inst_order(func);
        self.check_tombstones(&func.dfg);

        // 类型引用自检（v3 S3）：越界 `TypeId`/`SigRef` ⇒ 报错并**跳过**后面的
        // 类型相关检查（继续跑会在类型存储的 fail-closed 索引处 panic——那是"坏 IR
        // 变成崩溃"而不是诊断）。结构类检查（上面那批）不看类型存储，先跑完一起报。
        if self.check_type_refs(func, types) {
            self.check_immediates(func, types);
            // 捕获依附一条实际 CFG 出边；结果仍由普通 SSA 支配检查约束。
            let mut captured = HashSet::new();
            for (block, _) in func.dfg.blocks() {
                if func.dfg.term_kind(block) == Some(TermKind::AsmBr) {
                    match func.asm_output_captures(block) {
                        Ok(edges) => captured.extend(edges.into_iter().flatten()),
                        Err(error) => self.errors.push(VerifyError::InvalidImmediate {
                            inst: func.dfg.block_terminator(block).unwrap(),
                            detail: error.to_string(),
                        }),
                    }
                }
            }
            for (inst, data) in func.dfg.insts() {
                if data.opcode == Opcode::AsmResult && !captured.contains(&inst) {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: "AsmResult has no owning AsmBr output edge".into(),
                    });
                }
            }
            self.check_block_params(func, types);
            self.check_path_termination(func, types);
        }

        // fail-closed：无类型上下文时 8 类类型相关检查无法执行 → 明确报错
        // （不是静默放宽）。放在最后，保证结构类检查仍然跑完并一起上报。
        if self.ctx.is_none() {
            self.errors.push(VerifyError::MissingTypeContext);
        }

        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self.errors.clone())
        }
    }

    /// 类型引用自检（v3 S3）：IR 里的 `TypeId`/`SigRef` 是**数据**——文本解析、
    /// 跨模块拼接、pass 写错都可能产生越界句柄。此前的 `TypeStore::get`/
    /// `get_signature` 直接索引，校验器遇到坏句柄就 panic（实测：越界 `SigRef`
    /// 在 `types.rs` 的 `signatures[9999]` 处 `index out of bounds`）。
    ///
    /// 这里把"类型引用是否可解析"变成诊断（`BadTypeId`/`BadSigRef`），返回 `true`
    /// 才继续跑类型相关检查。无类型上下文（`ctx == None`）时无从判断，交给末尾的
    /// `MissingTypeContext` fail-closed 上报。
    fn check_type_refs(&mut self, func: &Function, types: Option<&TypeStore>) -> bool {
        let Some(store) = types else {
            return true;
        };

        let check_ty = |errs: &mut Vec<VerifyError>, what: &str, ty: TypeId| {
            if !store.contains_type(ty) {
                errs.push(VerifyError::BadTypeId {
                    what: what.to_string(),
                    ty,
                });
            }
        };

        // ① 函数签名（句柄本身 + 签名里的参数/返回类型）
        match store.signature_opt(func.signature) {
            None => {
                self.errors.push(VerifyError::BadSigRef {
                    what: "function signature".to_string(),
                    sr: func.signature,
                });
            }
            Some(sig) => {
                for (ty, _) in &sig.params {
                    check_ty(&mut self.errors, "signature param", *ty);
                }
                for ty in &sig.returns {
                    check_ty(&mut self.errors, "signature return", *ty);
                }
            }
        }

        // ② 所有值（含指令结果）的类型
        for (_v, vd) in func.dfg.values() {
            check_ty(&mut self.errors, "value", vd.ty);
        }

        // ③ 块参数类型
        for (_b, bd) in func.dfg.blocks() {
            for ty in &bd.params {
                check_ty(&mut self.errors, "block param", *ty);
            }
        }
        // 调用描述内的类型也是该函数 TypeStore 的句柄；先验证再比较，
        // 错误缓存或转换 pass 不能借元数据绕过类型引用检查。
        for (_, inst) in func.dfg.insts() {
            if let Some(call) = &inst.call {
                if let Some(sig) = &call.signature {
                    for &ty in &sig.params {
                        check_ty(&mut self.errors, "call signature", ty);
                    }
                }
                for attr in &call.ret_attrs {
                    for ty in [attr.byval, attr.sret].into_iter().flatten() {
                        check_ty(&mut self.errors, "call return attribute", ty);
                    }
                }
            }
            for attr in &inst.param_attrs {
                for ty in [attr.byval, attr.sret].into_iter().flatten() {
                    check_ty(&mut self.errors, "call parameter attribute", ty);
                }
            }
        }

        !self.errors.iter().any(|e| {
            matches!(
                e,
                VerifyError::BadTypeId { .. } | VerifyError::BadSigRef { .. }
            )
        })
    }

    fn check_entry(&mut self, func: &Function) {
        if func.entry_block.is_none() {
            self.errors.push(VerifyError::MissingEntry);
            return;
        }
        let entry = func.entry_block.unwrap();
        if func.dfg.block_opt(entry).is_none() {
            self.errors.push(VerifyError::MissingEntry);
            return;
        }

        // Check for multiple entry blocks: blocks with no predecessors
        // that aren't the designated entry block.复用 Function 的惰性
        // predecessors 缓存（避免每块全函数线性扫描的 O(B²)）。
        //
        // P0-14 修复：仅报"无前驱且**带参数**"的块为多入口——无前驱的
        // 空块（无参数，如 if-else 双方都 return 时结构化的空 merge 块）
        // 是合法不可达死块（LLVM 亦允许 unreachable 块）；带参数的无前驱
        // 块才真正异常（参数永不初始化 → 读未初始化值）。
        let preds = func.predecessors();
        let mut no_pred_blocks: Vec<Block> = Vec::new();
        for (block, block_data) in func.dfg.blocks() {
            let has_preds = preds.get(block).is_some_and(|p| !p.is_empty());
            if !has_preds && !block_data.param_values.is_empty() {
                no_pred_blocks.push(block);
            }
        }
        if no_pred_blocks.len() > 1 {
            self.errors.push(VerifyError::MultipleEntryBlocks {
                blocks: no_pred_blocks,
            });
        }
    }
}

impl Default for Verifier {
    fn default() -> Self {
        Self::new()
    }
}
