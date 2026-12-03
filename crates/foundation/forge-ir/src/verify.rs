//! IR 验证器 — 检查 SSA 属性、类型一致性、CFG 完整性。

use crate::Immediate;
use crate::entity::map::SecondaryMap;
use crate::entity::*;
use crate::error::IrError;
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

/// 诊断严重级（v3 方案 S6：severity 分级）。
///
/// 分界线是**"合法 IR 上的可疑现象" vs "不变量被破坏"**：
///
/// - [`VerifySeverity::Warning`]：IR 本身合法（LLVM 也接受），只是可疑或低效——
///   例如不可达死块（`UnreachableBlock` 的判据本身就是启发式：≤1 条指令且无参数的
///   死 merge 块已被豁免）。这类不该让 pass 门禁失败，也不该让用户以为 IR 坏了。
/// - [`VerifySeverity::Error`]：不变量被破坏（use-def 失真、块参数对不上、终结符
///   指向不存在/未终止的块……），下游读它会算出垃圾 ⇒ 必须失败。
///
/// 默认倾向 Error：**新增诊断一律先算 Error**，要降级必须给出"为什么合法"的理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VerifySeverity {
    /// 建议级：合法 IR 上的可疑现象（不参与严格门禁）。
    Warning,
    /// 违规级：不变量被破坏（严格门禁按它失败）。
    Error,
}

impl VerifyError {
    /// 该诊断的严重级（见 [`VerifySeverity`]）。
    pub fn severity(&self) -> VerifySeverity {
        match self {
            // 唯一的建议级：不可达块是**合法**的死代码（校验器只能提示可疑）。
            VerifyError::UnreachableBlock { .. } => VerifySeverity::Warning,
            _ => VerifySeverity::Error,
        }
    }

    /// 是否违规级（`severity() == Error`）。
    pub fn is_error(&self) -> bool {
        self.severity() == VerifySeverity::Error
    }
}
// ============================================================
// VerifyError
// ============================================================

#[derive(Clone, Debug)]
pub enum VerifyError {
    /// 校验器没有 `TypeContext`：类型相关检查（聚合/标量分类、指针/整型判定、
    /// GEP 索引类型等 8 类）无法执行。
    ///
    /// 历史实现对这些检查**静默跳过**（`.unwrap_or(false)`），于是"没有 ctx 的
    /// 校验"看起来通过、实际少了 8 类规则。现在它本身就是一个错误：
    /// 要么用 `Verifier::with_ctx(func.types.clone())`，要么明确接受"只做结构检查"
    /// 的降级（fail-closed，不静默）。
    MissingTypeContext,
    MissingEntry,
    UndefinedValue {
        value: Value,
        user: Inst,
        block: Block,
    },
    TypeMismatch {
        inst: Inst,
        expected: String,
        found: String,
    },
    MissingTerminator {
        block: Block,
    },
    BlockParamCountMismatch {
        /// 违规的**终结符指令**（S4 主体：终结符是指令，诊断可以点名它）。
        inst: Inst,
        /// 前驱块（终结符所在块）。
        block: Block,
        expected: usize,
        found: usize,
    },
    BlockArgTypeMismatch {
        block: Block,
        param_idx: usize,
        expected: TypeId,
        found: TypeId,
    },
    UnreachableBlock {
        block: Block,
    },
    OperandCountMismatch {
        inst: Inst,
        opcode: String,
        expected: usize,
        found: usize,
    },
    ResultCountMismatch {
        inst: Inst,
        opcode: String,
        expected: usize,
        found: usize,
    },
    ReturnTypeMismatch {
        /// `ret` 终结符指令。
        inst: Inst,
        block: Block,
        expected: usize,
        found: usize,
    },
    /// Multiple blocks have no predecessors — ambiguous entry points.
    /// The IR model uses a single designated entry block.
    MultipleEntryBlocks {
        blocks: Vec<Block>,
    },
    /// Use-list verification failed — indicates an IR manipulation bug.
    UseListInconsistency {
        details: Vec<IrError>,
    },
    /// An SSA value is used in a block not dominated by its definition.
    DominanceViolation {
        value: Value,
        user: Inst,
        user_block: Block,
        def_block: Block,
    },
    /// Instruction result value has wrong def info.
    ValueDefMismatch {
        value: Value,
        expected_def: String,
        found_def: String,
    },
    /// Function with non-void return has a path that doesn't return.
    PathWithoutReturn {
        last_block: Block,
    },
    /// 墓碑指令不满足规范形态（`tombstone = true` 却仍带内容/附件）。
    ///
    /// `what` = `"operands"` / `"immediates"` / `"metadata"` / `"param_attrs"`。
    /// 墓碑化必须走 `DataFlowGraph::tombstone_inst_low`
    /// （`kill_inst`/`Function::tombstone_inst`），手写"只改 opcode"会留下陈旧状态。
    TombstoneNotCanonical {
        inst: Inst,
        what: String,
    },
    /// IR 里引用了**类型存储范围之外**的 `TypeId`（v3 S3）。
    ///
    /// `what` 指出引用位置（如 `"value"` / `"inst result"` / `"block param"` /
    /// `"signature param"` / `"signature return"`）。类型句柄是数据，越界值必须
    /// 变成诊断：校验器此前会在 `TypeStore` 的 fail-closed 索引处 panic。
    BadTypeId {
        what: String,
        ty: TypeId,
    },
    InvalidLayout {
        detail: String,
    },
    /// IR 里引用了**签名表范围之外**的 `SigRef`（v3 S3）；语义同上，只是句柄是签名。
    BadSigRef {
        what: String,
        sr: SigRef,
    },
    /// Return 值数量与签名匹配但类型不符。
    ReturnValueTypeMismatch {
        /// `ret` 终结符指令。
        inst: Inst,
        block: Block,
        ret_idx: usize,
        expected: TypeId,
        found: TypeId,
    },
    /// 终结符目标块不存在（与 MissingTerminator 区分：终结符存在但目标非法）。
    InvalidTerminatorTarget {
        /// 违规的终结符指令。
        inst: Inst,
        block: Block,
        target: Block,
    },
    /// SSA 顺序违规：值在同一块内定义于使用之后（块间支配由 DominanceViolation 负责）。
    InstOrderViolation {
        value: Value,
        user: Inst,
        block: Block,
    },
    /// 终结符使用了不被支配的值（与指令级 DominanceViolation 区分）。
    TerminatorDominanceViolation {
        value: Value,
        /// 违规的终结符指令。
        inst: Inst,
        block: Block,
        def_block: Block,
    },
    /// select 的条件必须是 bool（i1）。
    SelectCondNotBool {
        inst: Inst,
    },
    /// icmp 操作数须为整型。
    IcmpOperandNotInt {
        inst: Inst,
    },
    /// fcmp 操作数须为浮点。
    FcmpOperandNotFloat {
        inst: Inst,
    },
    /// 比较指令缺条件 immediate（`Icmp` 须有 `Immediate::IntCC`、
    /// `Fcmp` 须有 `Immediate::FloatCC`）——条件不再是变体载荷，缺了就无法
    /// 确定比较语义，必须报错而不是按"默认条件"继续。
    MissingCondImmediate {
        inst: Inst,
        expected: &'static str,
    },
    /// 比较指令的条件 immediate 类型不对（`Icmp` 配了 `FloatCC`，或反之）。
    WrongCondImmediate {
        inst: Inst,
        expected: &'static str,
        found: &'static str,
    },
    /// 转换指令位宽关系非法（sext/zext 源须窄于目标；ireduce 反之；bitcast 同宽）。
    ConversionBitWidthMismatch {
        inst: Inst,
        expected: String,
        found: String,
    },
    /// 常量/立即数非法（ConstId 无效、位宽不匹配、extract_value 越界、switch case 重复等）。
    InvalidImmediate {
        inst: Inst,
        detail: String,
    },
    /// load 的地址操作数不是指针。
    LoadAddrNotPointer {
        inst: Inst,
    },
    /// store 的地址操作数不是指针。
    StoreAddrNotPointer {
        inst: Inst,
    },
    /// call 操作数不满足最低要求（无 callee 操作数 / call_indirect 首操作数非指针）。
    CallInvalidTarget {
        inst: Inst,
        detail: String,
    },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::MissingTypeContext => write!(
                f,
                "verifier has no TypeContext: 8 类类型相关检查无法执行——\
                 用 Verifier::with_ctx(func.types.clone()) 构造"
            ),
            VerifyError::MissingEntry => write!(f, "function has no entry block"),
            VerifyError::UndefinedValue { value, user, block } => {
                write!(
                    f,
                    "block {}: inst {} uses undefined value {}",
                    block, user, value
                )
            }
            VerifyError::TypeMismatch {
                inst,
                expected,
                found,
            } => {
                write!(
                    f,
                    "inst {}: type mismatch (expected {}, found {})",
                    inst, expected, found
                )
            }
            VerifyError::MissingTerminator { block } => {
                write!(f, "block {}: missing terminator", block)
            }
            VerifyError::BlockParamCountMismatch {
                inst,
                block,
                expected,
                found,
            } => {
                write!(
                    f,
                    "block {}: terminator inst {} jump args count {} != block params {}",
                    block, inst, found, expected
                )
            }
            VerifyError::BlockArgTypeMismatch {
                block,
                param_idx,
                expected,
                found,
            } => {
                write!(
                    f,
                    "block {}: param {} type mismatch (expected t{}, found t{})",
                    block, param_idx, expected.0, found.0
                )
            }
            VerifyError::UnreachableBlock { block } => {
                write!(f, "block {}: unreachable from entry", block)
            }
            VerifyError::OperandCountMismatch {
                inst,
                opcode,
                expected,
                found,
            } => {
                write!(
                    f,
                    "inst {}: {} operand count {} != expected {}",
                    inst, opcode, found, expected
                )
            }
            VerifyError::ResultCountMismatch {
                inst,
                opcode,
                expected,
                found,
            } => {
                write!(
                    f,
                    "inst {}: {} result count {} != expected {}",
                    inst, opcode, found, expected
                )
            }
            VerifyError::ReturnTypeMismatch {
                inst,
                block,
                expected,
                found,
            } => {
                write!(
                    f,
                    "block {}: ret inst {} value count {} != signature {}",
                    block, inst, found, expected
                )
            }
            VerifyError::MultipleEntryBlocks { blocks } => {
                write!(f, "multiple entry blocks: {:?}", blocks)
            }
            VerifyError::UseListInconsistency { details } => {
                write!(
                    f,
                    "use-list inconsistency: {}",
                    details
                        .first()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "unknown".to_string())
                )
            }
            VerifyError::DominanceViolation {
                value,
                user,
                user_block,
                def_block,
            } => {
                write!(
                    f,
                    "dominance violation: value {} defined in {} is used in {} (inst {})",
                    value, def_block, user_block, user
                )
            }
            VerifyError::ValueDefMismatch {
                value,
                expected_def,
                found_def,
            } => {
                write!(
                    f,
                    "value {} def mismatch: expected {}, found {}",
                    value, expected_def, found_def
                )
            }
            VerifyError::PathWithoutReturn { last_block } => {
                write!(
                    f,
                    "path without return: block {} does not terminate with return in non-void function",
                    last_block
                )
            }
            VerifyError::TombstoneNotCanonical { inst, what } => {
                write!(
                    f,
                    "tombstoned instruction {inst} still carries {what} (墓碑化须走 \
                     DataFlowGraph::tombstone_inst_low)"
                )
            }
            VerifyError::BadTypeId { what, ty } => {
                write!(
                    f,
                    "type id {ty} referenced by {what} is out of range of the type store \
                     (坏 IR 的类型句柄；TypeStore::entry_opt({ty}) == None)"
                )
            }
            VerifyError::InvalidLayout { detail } => write!(f, "{detail}"),
            VerifyError::BadSigRef { what, sr } => {
                write!(
                    f,
                    "signature ref {sr} referenced by {what} is out of range of the type store \
                     (坏 IR 的签名句柄；TypeStore::signature_opt({sr}) == None)"
                )
            }
            VerifyError::ReturnValueTypeMismatch {
                inst,
                block,
                ret_idx,
                expected,
                found,
            } => {
                write!(
                    f,
                    "block {}: ret inst {} value {} type mismatch (expected t{}, found t{})",
                    block, inst, ret_idx, expected.0, found.0
                )
            }
            VerifyError::InvalidTerminatorTarget {
                inst,
                block,
                target,
            } => {
                write!(
                    f,
                    "block {}: terminator inst {} targets nonexistent block {}",
                    block, inst, target
                )
            }
            VerifyError::InstOrderViolation { value, user, block } => {
                write!(
                    f,
                    "block {}: value {} defined after its use in inst {}",
                    block, value, user
                )
            }
            VerifyError::TerminatorDominanceViolation {
                value,
                inst,
                block,
                def_block,
            } => {
                write!(
                    f,
                    "dominance violation: terminator inst {} in block {} uses value {} defined in {}",
                    inst, block, value, def_block
                )
            }
            VerifyError::SelectCondNotBool { inst } => {
                write!(f, "select cond must be bool: inst {}", inst)
            }
            VerifyError::IcmpOperandNotInt { inst } => {
                write!(f, "icmp operands must be integer: inst {}", inst)
            }
            VerifyError::FcmpOperandNotFloat { inst } => {
                write!(f, "fcmp operands must be float: inst {}", inst)
            }
            VerifyError::MissingCondImmediate { inst, expected } => {
                write!(
                    f,
                    "compare instruction is missing its {} condition immediate: inst {}",
                    expected, inst
                )
            }
            VerifyError::WrongCondImmediate {
                inst,
                expected,
                found,
            } => {
                write!(
                    f,
                    "compare instruction expects a {} condition immediate but has {}: inst {}",
                    expected, found, inst
                )
            }
            VerifyError::ConversionBitWidthMismatch {
                inst,
                expected,
                found,
            } => {
                write!(
                    f,
                    "conversion bit-width mismatch at inst {}: expected {}, found {}",
                    inst, expected, found
                )
            }
            VerifyError::InvalidImmediate { inst, detail } => {
                write!(f, "invalid immediate at inst {}: {}", inst, detail)
            }
            VerifyError::LoadAddrNotPointer { inst } => {
                write!(f, "load address must be pointer: inst {}", inst)
            }
            VerifyError::StoreAddrNotPointer { inst } => {
                write!(f, "store address must be pointer: inst {}", inst)
            }
            VerifyError::CallInvalidTarget { inst, detail } => {
                write!(f, "invalid call target at inst {}: {}", inst, detail)
            }
        }
    }
}

// ============================================================
// Verifier
// ============================================================

/// 转换指令类型不匹配时的诊断文本：期望形态来自 `ops.toml` 的 `convert` 事实表，
/// 因此这里不需要按 opcode 写 13 条消息（规则只有一份）。
fn conversion_expectation(rule: &ConvertRule, src_ty: TypeId, dst_ty: TypeId) -> (String, String) {
    let class = |c: TypeClass| match c {
        TypeClass::Any => "any",
        TypeClass::Int => "int",
        TypeClass::Float => "float",
        TypeClass::Ptr => "ptr",
        TypeClass::Vector => "vector",
    };
    let found = format!("t{} → t{}", src_ty.0, dst_ty.0);
    let expected = match rule.width {
        WidthRule::Widen => format!(
            "{} src ({}) < {} dst ({})",
            class(rule.src),
            src_ty.0,
            class(rule.dst),
            dst_ty.0
        ),
        WidthRule::Narrow => format!(
            "{} src ({}) > {} dst ({})",
            class(rule.src),
            src_ty.0,
            class(rule.dst),
            dst_ty.0
        ),
        WidthRule::EqualBytes => format!("same bit-width ({} = {})", src_ty.0, dst_ty.0),
        WidthRule::EqualTotalBits => format!("same total width ({} = {})", src_ty.0, dst_ty.0),
        WidthRule::Any => format!("{} src → {} dst", class(rule.src), class(rule.dst)),
    };
    (expected, found)
}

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

    fn check_operand_counts(&mut self, dfg: &DataFlowGraph) {
        for (inst, instruction) in dfg.insts() {
            let expected = instruction.opcode.expected_operand_count();
            let found = instruction.operands.len();
            if expected > 0 && found != expected {
                // Skip variable-count opcodes (Call, CallIndirect, GEP,
                // Vbroadcast, Vconcat — 后两者 expected_operand_count 返回 0 占位)
                match instruction.opcode {
                    Opcode::Call
                    | Opcode::CallIndirect
                    | Opcode::GetElementPtr
                    | Opcode::Vbroadcast
                    | Opcode::Vconcat => continue,
                    _ => {}
                }
                self.errors.push(VerifyError::OperandCountMismatch {
                    inst,
                    opcode: instruction.opcode.mnemonic().to_string(),
                    expected,
                    found,
                });
            }
        }
    }

    fn check_types(&mut self, dfg: &DataFlowGraph, types: Option<&TypeStore>) {
        // Collect all defined values
        let mut defined: SecondaryMap<Value, TypeId> = SecondaryMap::new();
        for (v, vd) in dfg.values() {
            defined.insert(v, vd.ty);
        }

        for (inst, instruction) in dfg.insts() {
            // Check that instruction results have types
            for &result in &instruction.results {
                if !defined.contains_key(result) {
                    self.errors.push(VerifyError::UndefinedValue {
                        value: result,
                        user: inst,
                        block: instruction.block,
                    });
                }
            }

            // Operand type consistency for binary ops
            self.check_operand_types(inst, instruction, &defined, types);

            // Overflow arithmetic: results[1] must be bool (i1)
            if matches!(
                instruction.opcode,
                Opcode::SaddOverflow
                    | Opcode::UaddOverflow
                    | Opcode::SsubOverflow
                    | Opcode::UsubOverflow
                    | Opcode::SmulOverflow
                    | Opcode::UmulOverflow
            ) && instruction.results.len() >= 2
                && let Some(&ty) = defined.get(instruction.results[1])
                && ty != self.bool_ty()
            {
                self.errors.push(VerifyError::TypeMismatch {
                    inst,
                    expected: "bool (overflow flag)".to_string(),
                    found: format!("t{}", ty.0),
                });
            }

            // IsNull/IsNotNull result must be bool
            if matches!(instruction.opcode, Opcode::IsNull | Opcode::IsNotNull) {
                for &r in &instruction.results {
                    if let Some(&ty) = defined.get(r)
                        && ty != self.bool_ty()
                    {
                        self.errors.push(VerifyError::TypeMismatch {
                            inst,
                            expected: "bool".to_string(),
                            found: format!("t{}", ty.0),
                        });
                    }
                }
            }
        }
        // NOTE: Branch condition type check is intentionally lenient —
        // the builder may use integer values as branch conditions.
    }

    /// Check that operand types are consistent for binary/ternary ops.
    fn check_operand_types(
        &mut self,
        inst: Inst,
        instruction: &crate::ir::dfg::Instruction,
        defined: &SecondaryMap<Value, TypeId>,
        types: Option<&TypeStore>,
    ) {
        let op = &instruction.opcode;
        // 逐指令类型规则**族**声明在 `ops.toml`（`type_rule`），这里按族分派——
        // 不是"每个 opcode 一条手写 if"。穷举 match（无 `_` 臂）：新增族名会让
        // 这里编译失败，写成未实现的族名则构建期就报错（双向 fail-closed）。
        let mismatch = |this: &mut Self, inst: Inst, expected: String, found: String| {
            // 诊断里带上**这条指令本身**：只有 `Inst(206)` + 两个类型号时，
            // 排查基本靠猜（v27 M5/M6 两次踩过）。opcode + 操作数个数足以定位。
            this.errors.push(VerifyError::TypeMismatch {
                inst,
                expected: format!(
                    "{op:?}（{} 个操作数）：{expected}",
                    instruction.operands.len()
                ),
                found,
            });
        };
        match op.type_rule() {
            TypeRule::None => {}
            TypeRule::BinopSame
            | TypeRule::IntUnary
            | TypeRule::IntShift
            | TypeRule::ByteReverse
            | TypeRule::BinopPtrOff
            | TypeRule::Same3
            | TypeRule::CmpInt
            | TypeRule::CmpFloat
            | TypeRule::Select => {
                // 形状规则只有一份实现（`type_rules::check_shape`）：
                // verifier 在这里把违规翻成带指令上下文的诊断，builder 在
                // `emit_with_mem` 里用同一函数做 debug 断言。
                let operand_tys: Vec<Option<TypeId>> = instruction
                    .operands
                    .iter()
                    .map(|v| defined.get(*v).copied())
                    .collect();
                let result_ty = instruction
                    .results
                    .first()
                    .and_then(|v| defined.get(*v))
                    .copied();
                let violations =
                    crate::ir::type_rules::check_shape(*op, &operand_tys, result_ty, &types);
                for v in violations {
                    use crate::ir::type_rules::ShapeViolation as SV;
                    match v {
                        SV::IntegerRequired { found } => {
                            mismatch(self, inst, "integer".into(), format!("t{}", found.0))
                        }
                        SV::WholeBytesRequired { bits } => mismatch(
                            self,
                            inst,
                            "integer width divisible by 8".into(),
                            format!("{bits} bits"),
                        ),
                        SV::OperandTypeMismatch { expected, found } => mismatch(
                            self,
                            inst,
                            format!("t{}", expected.0),
                            // 带上**全部操作数的类型**：只有 "expected t2 / found t4" 时
                            // 分不清是"哪个操作数"错了（v27 M6 排查 const-fold 折叠出的
                            // `icmp eq i8 %x, i32 52` 时正卡在这）。
                            format!(
                                "t{}（操作数类型 {:?}）",
                                found.0,
                                operand_tys
                                    .iter()
                                    .map(|t| t.map(|t| format!("t{}", t.0)))
                                    .collect::<Vec<_>>()
                            ),
                        ),
                        SV::NotScalar { found } => {
                            mismatch(self, inst, "scalar".to_string(), format!("t{}", found.0))
                        }
                        SV::CondNotBool { .. } => {
                            self.errors.push(VerifyError::SelectCondNotBool { inst })
                        }
                        SV::ResultTypeMismatch { expected, found } => mismatch(
                            self,
                            inst,
                            format!("t{}", expected.0),
                            format!("t{}", found.0),
                        ),
                        SV::CompareClass { want_int } => {
                            if want_int {
                                self.errors.push(VerifyError::IcmpOperandNotInt { inst });
                            } else {
                                self.errors.push(VerifyError::FcmpOperandNotFloat { inst });
                            }
                        }
                        SV::CompareResult { expected, found } => mismatch(
                            self,
                            inst,
                            format!("i1 predicate with shape {expected:?}"),
                            format!("t{}", found.0),
                        ),
                    }
                }
            }
            TypeRule::CmpxchgPair => {
                // cmp（operands[1]）与 new（operands[2]）同类型（opaque-ptr-cmpxchg）
                if instruction.operands.len() >= 3 {
                    let t1 = defined.get(instruction.operands[1]);
                    let t2 = defined.get(instruction.operands[2]);
                    if let (Some(&a), Some(&b)) = (t1, t2)
                        && a != b
                    {
                        mismatch(self, inst, format!("t{}", a.0), format!("t{}", b.0));
                    }
                }
            }
            TypeRule::Convert => self.check_conversion(inst, instruction, defined, types),
            TypeRule::Load => {
                if let Some(&addr_ty) = instruction.operands.first().and_then(|v| defined.get(*v))
                    && !Self::is_pointer_ty(types, addr_ty)
                {
                    self.errors.push(VerifyError::LoadAddrNotPointer { inst });
                }
                // load 结果类型必须有大小（opaque/metadata 等占位类型——LLVM 拒绝）
                if let Some(rt) = instruction.results.first().and_then(|v| defined.get(*v))
                    && let Some(store) = types
                    && store.size_bytes(*rt) == 0
                {
                    mismatch(
                        self,
                        inst,
                        "loadable type with nonzero size".into(),
                        format!("type {rt:?} has no size (opaque/placeholder)"),
                    );
                }
            }
            TypeRule::Store => {
                if instruction.operands.len() >= 2
                    && let Some(&addr_ty) =
                        instruction.operands.get(1).and_then(|v| defined.get(*v))
                    && !Self::is_pointer_ty(types, addr_ty)
                {
                    self.errors.push(VerifyError::StoreAddrNotPointer { inst });
                }
            }
            TypeRule::Call | TypeRule::CallIndirect => {
                if instruction.call.is_none() {
                    self.errors.push(VerifyError::CallInvalidTarget {
                        inst,
                        detail: "missing CallSite".into(),
                    });
                }
                // **直接调用（`Call`）的被调方在立即数通道**（`Immediate::Func`），
                // 操作数只有实参——所以"至少 1 个操作数"这条检查对零参数调用是**错的**。
                // v27 M6 实测：`-C opt-level=2` 下 `pick()`（无参）被优化管线校验时
                // 报 `CallInvalidTarget { detail: "no callee operand" }`；debug 构建
                // 不跑优化 ⇒ 之前一直没暴露。
                // `CallIndirect` 才是"首操作数 = 函数指针"。
                if op.type_rule() == TypeRule::Call {
                    let has_func_imm = instruction
                        .immediates
                        .iter()
                        .any(|i| matches!(i, crate::ir::immediate::Immediate::Func(_)));
                    if !has_func_imm {
                        self.errors.push(VerifyError::CallInvalidTarget {
                            inst,
                            detail: "no callee immediate (`Immediate::Func`)".to_string(),
                        });
                    }
                } else if instruction.operands.is_empty() {
                    self.errors.push(VerifyError::CallInvalidTarget {
                        inst,
                        detail: "no callee operand".to_string(),
                    });
                } else if let Some(&callee_ty) = defined.get(instruction.operands[0])
                    && !Self::is_pointer_ty(types, callee_ty)
                {
                    self.errors.push(VerifyError::CallInvalidTarget {
                        inst,
                        detail: "call_indirect callee must be a pointer".to_string(),
                    });
                }
            }
        }
    }

    /// 转换指令的类型规则（源/目标类 + 位宽关系）——事实来自 `ops.toml` 的
    /// `convert` 表（`OpcodeInfo.convert`），这里只有一份实现。
    fn check_conversion(
        &mut self,
        inst: Inst,
        instruction: &crate::ir::dfg::Instruction,
        defined: &SecondaryMap<Value, TypeId>,
        types: Option<&TypeStore>,
    ) {
        let Some(rule) = instruction.opcode.info().convert else {
            // 生成期保证 `type_rule == Convert` ⇔ 有 convert 表；这里防御性返回，
            // 不 panic（公开 API 不 panic 的同一原则）。
            debug_assert!(false, "Convert 族缺少 convert 事实表");
            return;
        };
        let Some(&src_ty) = instruction.operands.first().and_then(|v| defined.get(*v)) else {
            return;
        };
        let Some(&dst_ty) = instruction.results.first().and_then(|v| defined.get(*v)) else {
            return;
        };
        // 类别：`Any` 不限制；`Vector` 只在能确认是向量时才判否（保持既有行为）
        //
        // **指针要先判**：内建 `TypeId::is_int()` 把 `TypeId::PTR` 也算作整数
        //（"指针在分类上也是整数"），若先判 int，`inttoptr`/`ptrtoint` 的
        // ptr 侧永远被归成 `Int` ⇒ 这两条转换规则的类检查**恒失败**
        //（v27 M5 排查 `__rust_realloc` 时实测：`dst=Some(Int)/要求 Ptr`）。
        // 有类型表时类别也必须查表：动态 i3/i24 与自定义浮点并非内建 TypeId，
        // 只查询其位宽而仍按内建 ID 分类，会把合法转换误报为未知类别。
        let class_of = |ty: TypeId| -> Option<TypeClass> {
            if Self::is_pointer_ty(types, ty) {
                Some(TypeClass::Ptr)
            } else if types.map_or_else(|| ty.is_int(), |store| store.is_int(ty)) {
                Some(TypeClass::Int)
            } else if types.map_or_else(|| ty.is_float(), |store| store.is_float(ty)) {
                Some(TypeClass::Float)
            } else if types.map(|store| store.is_vector(ty)).unwrap_or(false) {
                Some(TypeClass::Vector)
            } else {
                None
            }
        };
        let class_matches = |want: TypeClass, ty: TypeId, rule: &ConvertRule| -> bool {
            if want == TypeClass::Any {
                return true;
            }
            // Vbitcast（EqualTotalBits）在既有实现里只在两侧都是向量时比较总位宽，
            // 非向量不报错——因此这里对"未知类别"也放行，由位宽规则决定是否检查。
            let known = class_of(ty);
            if known.is_none() && rule.width == WidthRule::EqualTotalBits {
                return true;
            }
            known == Some(want)
        };
        let src_ok = class_matches(rule.src, src_ty, &rule);
        let dst_ok = class_matches(rule.dst, dst_ty, &rule);
        // 标量位宽：有 ctx 就问 store（**指针宽度按 DataLayout**、动态整数位宽
        // 也能答）；没有 ctx 时退到内建标量表。两者都给不出（非标量）→ 0——
        // 那种情形上面的类检查已经报了错，位宽比较的结果不影响诊断。
        let scalar_bits = |ty: TypeId| -> u32 {
            match types {
                Some(store) => store.scalar_bits(ty).unwrap_or(0),
                None => ty.builtin_scalar_bits().unwrap_or(0),
            }
        };
        let width_ok = match rule.width {
            WidthRule::Any => true,
            WidthRule::Widen => scalar_bits(src_ty) < scalar_bits(dst_ty),
            WidthRule::Narrow => scalar_bits(src_ty) > scalar_bits(dst_ty),
            WidthRule::EqualBytes => {
                if let Some(store) = types {
                    store.size_bytes(src_ty) == store.size_bytes(dst_ty)
                } else {
                    scalar_bits(src_ty) == scalar_bits(dst_ty)
                }
            }
            WidthRule::EqualTotalBits => {
                // 向量总位宽相同（经 TypeStore 查 len × elem bits）；非向量不比较
                let Some(store) = types else {
                    return;
                };
                let vector_bits = |ty: TypeId| match store.get(ty) {
                    TypeEntry::Vector { elem, len } => match store.get(*elem) {
                        TypeEntry::Int { bits } => Some(bits * len),
                        TypeEntry::Float { fmt } => Some(fmt.total_bits() as u32 * len),
                        _ => None,
                    },
                    _ => None,
                };
                match (vector_bits(src_ty), vector_bits(dst_ty)) {
                    (Some(s), Some(d)) => s == d,
                    _ => true,
                }
            }
        };
        if !src_ok || !dst_ok || !width_ok {
            let (expected, mut found) = conversion_expectation(&rule, src_ty, dst_ty);
            // 诊断：`found` 原本只有类型号，看不出是**哪一项**没过（类不匹配还是位宽不匹配）。
            // 这里补一句"哪一项失败"——否则只能靠猜（v27 M5 排查 `inttoptr i64→ptr` 时踩过）。
            if !src_ok || !dst_ok {
                found.push_str(&format!(
                    "（类别不匹配：src={:?}/要求 {:?}，dst={:?}/要求 {:?}）",
                    class_of(src_ty),
                    rule.src,
                    class_of(dst_ty),
                    rule.dst
                ));
            } else {
                found.push_str("（位宽不匹配）");
            }
            self.errors.push(VerifyError::ConversionBitWidthMismatch {
                inst,
                expected,
                found,
            });
        }
    }

    /// 类型是否指针（经传入的存储查 `TypeEntry::Pointer`；无类型上下文时按预设
    /// `TypeId::PTR` 判断）。用传入的 `&TypeStore` 而不是自己取锁——v3 S3 读路径纪律。
    fn is_pointer_ty(types: Option<&TypeStore>, ty: TypeId) -> bool {
        match types {
            Some(store) => matches!(store.entry_opt(ty), Some(TypeEntry::Pointer { .. })),
            None => ty == TypeId::PTR,
        }
    }

    /// 立即数/常量有效性：ConstId 可解析、extract_value/insert_value 索引越界、
    /// switch case 值重复。
    /// GEP 首个索引按完整对象步进，后续索引才进入字段或元素。
    /// struct 位置必须是 i32 常量；数组与向量的动态索引仍保留确定的元素类型。
    fn check_gep_indices(
        &mut self,
        func: &Function,
        inst: crate::Inst,
        instruction: &Instruction,
        types: Option<&TypeStore>,
    ) {
        let Some(Immediate::Type(indexed)) = instruction.immediates.first() else {
            return;
        };
        // 用调用方传下来的存储（v3 S3 读路径纪律），不再自己取锁
        let Some(ts) = types else {
            return;
        };
        let mut cur = *indexed;
        for (k, v) in instruction.operands.iter().skip(1).enumerate() {
            if k == 0 {
                continue;
            }
            match ts.entry_opt(cur) {
                Some(TypeEntry::Struct { .. }) => {}
                Some(
                    TypeEntry::Array { elem, .. }
                    | TypeEntry::Vector { elem, .. }
                    | TypeEntry::ScalableVector { elem, .. },
                ) => {
                    cur = *elem;
                    continue;
                }
                _ => {
                    self.errors.push(VerifyError::TypeMismatch {
                        inst,
                        expected: "aggregate or vector type for further index".into(),
                        found: format!("scalar {cur:?}"),
                    });
                    return;
                }
            }
            // struct 位置：索引必须是 i32（LLVM LangRef：结构体索引仅 i32 常量）
            if let Some(ty) = func.dfg.value_type(*v)
                && ty != TypeId::I32
            {
                self.errors.push(VerifyError::TypeMismatch {
                    inst,
                    expected: "i32 struct index".into(),
                    found: format!("{ty:?}"),
                });
                return;
            }
            // 结构体只能以常量字段号推进；先查存在性，坏句柄不能导致 panic。
            // 越界访问一律报错而非 panic：`check_uses` 只记录错误不中止，
            // 因此坏 IR 仍可能走到这里（历史实现直接 `values[v.0]`/`insts[ii.0]`
            // 会 panic——公开 API 不得 panic）。
            let Some(vd) = func.dfg.value_data_opt(*v) else {
                self.errors.push(VerifyError::UndefinedValue {
                    value: *v,
                    user: inst,
                    block: func.dfg.inst_data(inst).block,
                });
                return;
            };
            let idx_const = match vd.def {
                crate::ValueDef::Inst(ii, 0) => func.dfg.inst_data_opt(ii).and_then(|di| {
                    di.immediates.first().and_then(|i| match i {
                        Immediate::Int(x) => Some(*x),
                        Immediate::Uint(x) => Some(*x as i64),
                        Immediate::Const(c) => func.constants.bits(*c).map(|v| v.bits as i64),
                        _ => None,
                    })
                }),
                _ => None,
            };
            let next = match idx_const {
                Some(c) => u32::try_from(c)
                    .ok()
                    .and_then(|index| ts.aggregate_elem_type(cur, index)),
                None => {
                    // S4.1：struct 位置非常量索引——LLVM 拒绝（LangRef：
                    // struct 索引必须是 i32 常量）
                    self.errors.push(VerifyError::TypeMismatch {
                        inst,
                        expected: "constant i32 struct index".into(),
                        found: "non-constant index".into(),
                    });
                    return;
                }
            };
            match next {
                Some(t) => cur = t,
                None => {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: "GEP struct index out of range".into(),
                    });
                    return;
                }
            }
        }
    }

    fn check_immediates(&mut self, func: &Function, types: Option<&TypeStore>) {
        let dfg = &func.dfg;
        for (inst, instruction) in dfg.insts() {
            if instruction.opcode == Opcode::InlineAsm && instruction.immediates.len() != 2 {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "InlineAsm requires constraints and text only; use AsmBr for labels"
                        .into(),
                });
            }
            // 标签名属于字符串表；CFG 目标则始终是 Block，与目标指针和指令宽度无关。
            if instruction.opcode == Opcode::AsmBr
                && let Some(view) = dfg.term_asm_br(instruction.block)
                && let Some(store) = types
            {
                let mut names = HashSet::new();
                for (index, edge) in view.edges.iter().enumerate() {
                    let name = store.lookup_str(edge.name);
                    let valid = if view.fallthrough && index == 0 {
                        name.is_empty()
                    } else {
                        !name.is_empty() && names.insert(name)
                    };
                    if !valid {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst,
                            detail:
                                "AsmBr labels must be nonempty and unique; fallthrough is unnamed"
                                    .into(),
                        });
                    }
                }
            }
            // 比较条件 immediate（v3 S1：条件从变体载荷归一到 immediate 通道）
            // —— `Icmp`/`Fcmp` 必须恰好带一条对应类型的条件，缺/错都 fail-closed。
            if let Some(kind) = instruction.opcode.cond_kind() {
                use crate::ir::opcode::CondKind;
                let (expected, present) = match kind {
                    CondKind::IntCC => (
                        "IntCC",
                        instruction
                            .immediates
                            .iter()
                            .any(|im| im.as_int_cc().is_some()),
                    ),
                    CondKind::FloatCC => (
                        "FloatCC",
                        instruction
                            .immediates
                            .iter()
                            .any(|im| im.as_float_cc().is_some()),
                    ),
                };
                if !present {
                    // 区分"完全没给"与"给了另一类条件"，两者都是错但诊断不同
                    let other = instruction.immediates.iter().find_map(|im| {
                        match (im.as_int_cc(), im.as_float_cc()) {
                            (Some(_), _) => Some("IntCC"),
                            (_, Some(_)) => Some("FloatCC"),
                            _ => None,
                        }
                    });
                    match other {
                        Some(found) => self.errors.push(VerifyError::WrongCondImmediate {
                            inst,
                            expected,
                            found,
                        }),
                        None => self
                            .errors
                            .push(VerifyError::MissingCondImmediate { inst, expected }),
                    }
                }
            }
            // GEP struct 索引必须是 i32（LLVM LangRef：getelementptr 的结构体
            // 索引只能是 i32 常量——i64 等其他整数类型被 llvm-as 拒绝）
            if instruction.opcode == Opcode::GetElementPtr {
                self.check_gep_indices(func, inst, instruction, types);
            }
            // RMW 的运算决定值域：xchg 可传整数/指针/浮点，fadd/fsub 仅浮点，
            // 其余操作仅整数。不能把指针算术当作整数 RMW 偷渡。
            if instruction.opcode == Opcode::AtomicRmw
                && let Some(Immediate::Uint(op)) = instruction.immediates.first()
            {
                use crate::ir::opcode::AtomicRmwOp as R;
                let float_ops = matches!(
                    *op,
                    o if o == R::Fadd as u64 || o == R::Fsub as u64
                );
                if let Some(&val_ty) = instruction.operands.get(1)
                    && let Some(ty) = dfg.value_type(val_ty)
                    && let Some(store) = types
                {
                    let mismatch = if *op == R::Xchg as u64 {
                        !(store.is_int(ty) || store.is_float(ty) || store.is_ptr(ty))
                    } else if float_ops {
                        !store.is_float(ty)
                    } else {
                        !store.is_int(ty)
                    };
                    if mismatch {
                        self.errors.push(VerifyError::TypeMismatch {
                            inst,
                            expected: format!(
                                "{} value",
                                if float_ops { "float" } else { "integer" }
                            ),
                            found: format!("t{}", ty.0),
                        });
                    }
                }
            }
            if instruction.opcode == Opcode::OutgoingArgAddr {
                let valid = instruction.operands.is_empty()
                    && matches!(instruction.immediates.as_slice(), [Immediate::Uint(n)] if *n <= u64::from(u32::MAX))
                    && instruction.results.len() == 1
                    && func.dfg.value_type(instruction.results[0]) == Some(TypeId::PTR);
                if !valid {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: "outgoing_arg_addr requires no operands, one u32 byte-count Uint and one PTR result".into(),
                    });
                }
            }
            if instruction.opcode == Opcode::TlsAddr
                && let Err(detail) = crate::TlsAddress::decode_inst(instruction, dfg)
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: detail.into(),
                });
            }
            if instruction.opcode == Opcode::ShuffleVector
                && let Some(types) = types
                && let Err(detail) = crate::VectorShuffle::decode_inst(instruction, dfg, types)
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: detail.into(),
                });
            }
            if instruction.opcode == Opcode::Alloca {
                let valid = instruction.operands.is_empty()
                    && instruction.results.len() == 1
                    && func.dfg.value_type(instruction.results[0]) == Some(TypeId::PTR);
                let detail = crate::AllocaInfo::decode(&instruction.immediates)
                    .err()
                    .or_else(|| {
                        (!valid).then_some("alloca requires no operands and one PTR result")
                    });
                if let Some(detail) = detail {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: detail.into(),
                    });
                }
            }
            // 解码、类型与对齐共同构成原子契约；不能接受“有 atomic 标志”的普通访存。
            match instruction.atomic_info() {
                Err(detail) => self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: detail.into(),
                }),
                Ok(None) => {
                    if instruction.flags.contains(crate::InstFlags::ATOMIC) {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst,
                            detail: "atomic flag requires an explicit atomic opcode".into(),
                        });
                    }
                }
                Ok(Some(info)) => {
                    if !(instruction.mem_flags - crate::ir::mem_flags::MemFlags::VOLATILE)
                        .is_empty()
                    {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst, detail: "atomic memory flags permit only volatile; ordering, scope and alignment are explicit".into(),
                        });
                    }
                    if let Some(align) = info.align {
                        let (address, value) = match instruction.opcode {
                            Opcode::AtomicLoad => {
                                (instruction.operands.first(), instruction.results.first())
                            }
                            Opcode::AtomicStore => {
                                (instruction.operands.get(1), instruction.operands.first())
                            }
                            _ => (instruction.operands.first(), instruction.operands.get(1)),
                        };
                        if let Some(address_ty) = address.and_then(|v| dfg.value_type(*v))
                            && !Self::is_pointer_ty(types, address_ty)
                        {
                            self.errors.push(VerifyError::LoadAddrNotPointer { inst });
                        }
                        if let (Some(store), Some(ty)) =
                            (types, value.and_then(|v| dfg.value_type(*v)))
                        {
                            let bytes = store.size_bytes(ty);
                            let valid_type = match store.get(ty) {
                                TypeEntry::Int { bits } => *bits >= 8 && bits.is_power_of_two(),
                                TypeEntry::Pointer { .. } => true,
                                TypeEntry::Float { .. } => matches!(
                                    instruction.opcode,
                                    Opcode::AtomicLoad | Opcode::AtomicStore | Opcode::AtomicRmw
                                ),
                                _ => false,
                            };
                            if !valid_type || !bytes.is_power_of_two() || align < bytes {
                                self.errors.push(VerifyError::TypeMismatch {
                                    inst, expected: "atomic scalar with power-of-two byte size and alignment >= size".into(),
                                    found: format!("{ty:?}, size={bytes}, align={align}"),
                                });
                            }
                            if matches!(instruction.opcode, Opcode::Cmpxchg | Opcode::AtomicRmw)
                                && instruction.results.first().and_then(|v| dfg.value_type(*v))
                                    != Some(ty)
                            {
                                self.errors.push(VerifyError::TypeMismatch {
                                    inst,
                                    expected: format!("{ty:?}"),
                                    found: "atomic result differs from value type".into(),
                                });
                            }
                        }
                    }
                }
            }
            // 算术标志合法性：nsw/nuw 仅 add/sub/mul/shl；exact 仅 udiv/sdiv/lshr/ashr
            //（LLVM：`add nsw i32 %a, i32 %b` / `udiv exact i32 %a, i32 %b`）
            if instruction
                .flags
                .intersects(crate::InstFlags::NSW | crate::InstFlags::NUW)
                && !matches!(
                    instruction.opcode,
                    Opcode::Iadd
                        | Opcode::Isub
                        | Opcode::Imul
                        | Opcode::Ishl
                        | Opcode::Vadd
                        | Opcode::Vsub
                        | Opcode::Vmul
                )
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "nsw/nuw only valid on add/sub/mul/shl".to_string(),
                });
            }
            if instruction.flags.contains(crate::InstFlags::EXACT)
                && !matches!(
                    instruction.opcode,
                    Opcode::Udiv | Opcode::Sdiv | Opcode::Ushr | Opcode::Sshr | Opcode::Vdiv
                )
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "exact only valid on udiv/sdiv/lshr/ashr".to_string(),
                });
            }
            // fast-math 标志仅浮点运算指令（LLVM：`fmul fast float %a, %b`）
            if instruction.flags.intersects(crate::InstFlags::FMF_FAST)
                && !matches!(
                    instruction.opcode,
                    Opcode::Fadd
                        | Opcode::Fsub
                        | Opcode::Fmul
                        | Opcode::Fdiv
                        | Opcode::Frem
                        | Opcode::Fsqrt
                        | Opcode::Fma
                        | Opcode::Fmin
                        | Opcode::Fmax
                        | Opcode::Fneg
                        | Opcode::Vadd
                        | Opcode::Vsub
                        | Opcode::Vmul
                        | Opcode::Vdiv
                        | Opcode::Fcopysign
                )
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "fast-math flags only valid on float arithmetic".to_string(),
                });
            }
            // ConstId 有效性（跨 tag 池解析）
            for imm in &instruction.immediates {
                if let Immediate::Const(cid) = imm {
                    let valid = func.constants.get(*cid).is_some();
                    if !valid {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst,
                            detail: format!("invalid ConstId {}", cid),
                        });
                    }
                }
            }
            // vconst：常量池字节长度必须等于向量类型大小（lane 数量与类型匹配，
            // 防止 lane 缺失/多余导致降级错位）
            if instruction.opcode == Opcode::Vconst
                && let Some(Immediate::Const(cid)) = instruction.immediates.first()
                && let Some(&r) = instruction.results.first()
                && let Some(ty) = dfg.value_type(r)
                && let Some(store) = types
            {
                let expected = store.size_bytes(ty) as usize;
                if let Some(data) = func.constants.vector(*cid)
                    && data.len() != expected
                {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: format!(
                            "vconst data size {} != vector type size {expected}",
                            data.len()
                        ),
                    });
                }
            }
            // extract_value/insert_value 索引越界（聚合类型字段数）
            // agg 类型来源：普通路径取操作数类型；聚合常量路径取 immediates[2]=Type
            if matches!(
                instruction.opcode,
                Opcode::ExtractValue | Opcode::InsertValue
            ) && let Some(Immediate::Uint(idx)) = instruction.immediates.first()
                && let Some(agg_ty) = instruction
                    .operands
                    .first()
                    .and_then(|v| dfg.value_type(*v))
                    .or_else(|| match instruction.immediates.get(2) {
                        Some(Immediate::Type(t)) => Some(*t),
                        _ => None,
                    })
            {
                let field_count = if let Some(store) = types {
                    match store.get(agg_ty) {
                        TypeEntry::Struct { fields, .. } => Some(fields.len() as u64),
                        TypeEntry::Array { len, .. } => Some(*len),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(n) = field_count
                    && *idx >= n
                {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: format!(
                            "extract/insert index {} out of bounds ({} fields)",
                            idx, n
                        ),
                    });
                }
            }
            // insert_value 值类型匹配（LLVM：插入值类型 = 目标字段类型）
            if instruction.opcode == Opcode::InsertValue
                && let Some(&val) = instruction.operands.get(1)
                && let Some(val_ty) = dfg.value_type(val)
                && let Some(agg_ty) = instruction
                    .operands
                    .first()
                    .and_then(|v| dfg.value_type(*v))
                    .or_else(|| match instruction.immediates.get(2) {
                        Some(Immediate::Type(t)) => Some(*t),
                        _ => None,
                    })
                && let Some(Immediate::Uint(idx)) = instruction.immediates.first()
                && let Some(store) = types
            {
                let field_ty = match store.get(agg_ty) {
                    TypeEntry::Struct { fields, .. } => fields.get(*idx as usize).map(|f| f.ty),
                    TypeEntry::Array { elem, .. } => Some(*elem),
                    _ => None,
                };
                if let Some(ft) = field_ty
                    && ft != val_ty
                {
                    self.errors.push(VerifyError::TypeMismatch {
                        inst,
                        expected: format!("t{}", ft.0),
                        found: format!("t{}", val_ty.0),
                    });
                }
            }
        }
        // switch case 值重复
        for (block, _bd) in dfg.blocks() {
            if let Some(view) = dfg.term_switch(block) {
                let mut seen: HashSet<i64> = HashSet::new();
                for case in &view.cases {
                    if !seen.insert(case.value) {
                        self.errors.push(VerifyError::InvalidImmediate {
                            // 终结符是指令（S4 主体）：诊断点名那条 `switch` 指令，
                            // 不再伪造 `Inst(u32::MAX)`。
                            inst: dfg
                                .block_terminator(block)
                                .expect("switch 投影命中 ⇒ 终结符指令存在"),
                            detail: format!("duplicate switch case value {}", case.value),
                        });
                    }
                }
            }
        }
    }

    fn check_uses(&mut self, dfg: &DataFlowGraph) {
        // Collect all defined values
        let mut defined: HashSet<Value> = HashSet::new();
        for (v, _) in dfg.values() {
            defined.insert(v);
        }
        // **活定义集**：值存在 ≠ 它"还有定义"——指令可能已从块的 `inst_order` 里
        // 被摘掉（或整块被清空），而值仍被引用。只看 `dfg.values()` 会漏掉这一类：
        // v27 M6 实测（SCCP 清空不可达块之后），可达代码仍在引用被摘掉的常量值——
        // IR 打印成 `%v1`、后端拿到垃圾，编译"成功"但结果错。
        let mut live_insts: HashSet<Inst> = HashSet::new();
        for block in dfg.block_data_iter() {
            for &i in &block.inst_order {
                live_insts.insert(i);
            }
        }
        let is_live = |v: Value| -> bool {
            let Some(vd) = dfg.value_data_opt(v) else {
                return false;
            };
            match vd.def {
                // 墓碑（Nop）不算活定义：值仍被引用时是真错误（此前放行 ⇒ 静默通过）。
                ValueDef::Inst(i, _) => live_insts.contains(&i) && !dfg.inst_data(i).is_tombstone(),
                ValueDef::Param(b, idx) => {
                    (b.0 as usize) < dfg.block_count() && (idx as usize) < dfg.block(b).params.len()
                }
                // 聚合常量 / 未定义占位：不需要指令定义。
                ValueDef::AggConst(_) | ValueDef::UndefNamed(_) => true,
            }
        };

        for (inst, instruction) in dfg.insts() {
            for &operand in &instruction.operands {
                if !defined.contains(&operand) || !is_live(operand) {
                    self.errors.push(VerifyError::UndefinedValue {
                        value: operand,
                        user: inst,
                        block: instruction.block,
                    });
                }
            }
        }

        // Check terminator values（终结符是指令 ⇒ 诊断点名真实指令句柄）
        for (block, _block_data) in dfg.blocks() {
            let term_inst = dfg.block_terminator(block);
            for val in dfg.term_used_values(block) {
                if !defined.contains(&val) {
                    self.errors.push(VerifyError::UndefinedValue {
                        value: val,
                        user: term_inst.expect("终结符用值来自终结符指令"),
                        block,
                    });
                }
            }
        }
    }

    fn check_block_params(&mut self, func: &Function, types: Option<&TypeStore>) {
        let dfg = &func.dfg;
        // 签名从校验入口的唯一快照读取；`None` 只在缺类型上下文时出现（另有诊断）。
        let signature_rets: Vec<TypeId> = match types {
            Some(store) => store.get_signature(func.signature).returns.clone(),
            None => func.return_types(),
        };
        // 复用 Function 的惰性 predecessors 缓存（避免每块全函数扫描的 O(B²)）
        let preds = func.predecessors();

        for (block, block_data) in dfg.blocks() {
            let expected_params = block_data.params.len();

            // 仅遍历本块的实际前驱，检查其终结符传给本块的参数
            if let Some(block_preds) = preds.get(block) {
                for &pred in block_preds {
                    if dfg.block_opt(pred).is_none() {
                        continue;
                    }
                    // 前驱终结符指令（诊断点名它）+ 传给本块的实参（投影读取）
                    let pred_term_inst =
                        dfg.block_terminator(pred).expect("前驱已终止（投影命中）");
                    if let Some((_, then_block, then_args, else_block, else_args)) =
                        dfg.term_branch(pred)
                    {
                        if then_block == block {
                            if then_args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: then_args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    then_block,
                                    then_args,
                                    block_data,
                                );
                            }
                        }
                        if else_block == block {
                            if else_args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: else_args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    else_block,
                                    else_args,
                                    block_data,
                                );
                            }
                        }
                    } else if let Some((target, args)) = dfg.term_jump(pred) {
                        if target == block {
                            if args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    target,
                                    args,
                                    block_data,
                                );
                            }
                        }
                    } else if let Some(view) = dfg.term_switch(pred) {
                        let default_block = view.default_block;
                        let default_args = view.default_args;
                        // Default case
                        if default_block == block {
                            if default_args.len() != expected_params {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: pred_term_inst,
                                    block: pred,
                                    expected: expected_params,
                                    found: default_args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    default_block,
                                    default_args,
                                    block_data,
                                );
                            }
                        }
                        // Case branches
                        for case in view.cases.iter() {
                            let case_block = case.target;
                            let case_args = case.args;
                            if case_block == block {
                                if case_args.len() != expected_params {
                                    self.errors.push(VerifyError::BlockParamCountMismatch {
                                        inst: pred_term_inst,
                                        block: pred,
                                        expected: expected_params,
                                        found: case_args.len(),
                                    });
                                } else {
                                    Self::check_arg_types(
                                        &mut self.errors,
                                        dfg,
                                        case_block,
                                        case_args,
                                        block_data,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            // Check Return: 数量与类型都须匹配签名
            if let Some(values) = dfg.term_return_values(block) {
                let ret_inst = dfg
                    .block_terminator(block)
                    .expect("ret 投影命中 ⇒ 终结符指令存在");
                if values.len() != signature_rets.len() {
                    self.errors.push(VerifyError::ReturnTypeMismatch {
                        inst: ret_inst,
                        block,
                        expected: signature_rets.len(),
                        found: values.len(),
                    });
                } else {
                    for (i, (&v, &expected)) in values.iter().zip(signature_rets.iter()).enumerate()
                    {
                        if let Some(found) = dfg.value_type(v)
                            && found != expected
                        {
                            self.errors.push(VerifyError::ReturnValueTypeMismatch {
                                inst: ret_inst,
                                block,
                                ret_idx: i,
                                expected,
                                found,
                            });
                        }
                    }
                }
            }
        }
    }

    /// Check that jump/branch arguments match target block parameter types.
    fn check_arg_types(
        errors: &mut Vec<VerifyError>,
        dfg: &DataFlowGraph,
        target_block: Block,
        args: &[Value],
        target_data: &crate::ir::dfg::BlockData,
    ) {
        for (idx, (&arg, &param_ty)) in args.iter().zip(target_data.params.iter()).enumerate() {
            if let Some(arg_ty) = dfg.value_type(arg)
                && arg_ty != param_ty
            {
                errors.push(VerifyError::BlockArgTypeMismatch {
                    block: target_block,
                    param_idx: idx,
                    expected: param_ty,
                    found: arg_ty,
                });
            }
        }
    }

    fn check_terminators(&mut self, dfg: &DataFlowGraph) {
        for (block, _block_data) in dfg.blocks() {
            if dfg.term_kind(block) == Some(TermKind::AsmBr) {
                let term = dfg.block_terminator(block).unwrap();
                if let Some(view) = dfg.term_asm_br(block) {
                    for edge in view.edges {
                        if let Some(target) = dfg.block_opt(edge.target) {
                            if edge.args.len() != target.params.len() {
                                self.errors.push(VerifyError::BlockParamCountMismatch {
                                    inst: term,
                                    block,
                                    expected: target.params.len(),
                                    found: edge.args.len(),
                                });
                            } else {
                                Self::check_arg_types(
                                    &mut self.errors,
                                    dfg,
                                    edge.target,
                                    edge.args,
                                    target,
                                );
                            }
                        }
                    }
                } else {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst: term,
                        detail: "invalid AsmBr encoding".into(),
                    });
                }
            }
            // 块从未设置终结符（构建遗漏）→ MissingTerminator。
            // FunctionBuilder::finish 有防御，但手构 dfg 的函数可绕过，verify 必须兜底。
            if dfg.term_kind(block).is_none() {
                self.errors.push(VerifyError::MissingTerminator { block });
            }
            // 全部跳转目标必须存在（投影读取；Unreachable 是合法显式终结符）。
            // 用 succ 集合而不是逐变体 match：目标集合的语义在 `block_successors`
            // 里只有一处定义（S4-e 起 forge-opt 也走同一处）。
            for target in dfg.block_successors(block) {
                if dfg.block_opt(target).is_none() {
                    self.errors.push(VerifyError::InvalidTerminatorTarget {
                        inst: dfg
                            .block_terminator(block)
                            .expect("后继存在 ⇒ 终结符指令存在"),
                        block,
                        target,
                    });
                }
            }
        }
    }

    fn check_use_lists(&mut self, func: &Function) {
        if let Err(errors) = func.use_lists.verify(&func.dfg) {
            self.errors
                .push(VerifyError::UseListInconsistency { details: errors });
        }
    }

    fn check_reachability(&mut self, func: &Function) {
        // BFS from the entry block — if no entry block, already reported in check_entry
        let entry = match func.entry_block {
            Some(e) => e,
            None => return,
        };

        let mut reachable = HashSet::new();
        let mut worklist = vec![entry];
        reachable.insert(entry);

        while let Some(block) = worklist.pop() {
            for succ in func.dfg.block_successors(block) {
                if reachable.insert(succ) {
                    worklist.push(succ);
                }
            }
        }

        for (block, block_data) in func.dfg.blocks() {
            if !reachable.contains(&block) {
                // P0-14 修复：豁免**近空**不可达块——结构化控制流（if-else
                // 双方 return）合法产生死 merge 块（至多 1 条内部指令/无参数，
                // LLVM 亦允许 unreachable 块）。多条指令的不可达块才是可疑
                // 产物（死代码泄漏 / 未初始化）。
                let is_dead_merge =
                    block_data.inst_order.len() <= 1 && block_data.param_values.is_empty();
                if !is_dead_merge {
                    self.errors.push(VerifyError::UnreachableBlock { block });
                }
            }
        }
    }

    /// Check that every ValueDef is consistent with the DFG state.
    /// - ValueDef::Inst(i, idx): i exists and idx < opcode.result_count()
    /// - ValueDef::Param(b, idx): b exists and idx < block.params.len()
    ///
    /// 已删除指令（Nop 墓碑）的残留值：仅当**仍被使用**时才是错误
    /// （`Function::kill_inst` 的正常结果是留下无使用者的 VOID 残留值）。
    ///
    /// 同一条"残留值只看是否仍被使用"的纪律也适用于**活指令被清空结果**的场景
    /// （v31：聚合返回/va_arg 聚合档会把 call 的 results 清掉、把旧结果值登记成
    /// "住在缓冲里"）——此时旧值已无使用者，它不再是可观察的 SSA 定义。
    fn check_value_defs(&mut self, func: &Function) {
        let dfg = &func.dfg;
        for (value, vd) in dfg.values() {
            match vd.def {
                ValueDef::Inst(inst, result_idx) => {
                    if (inst.0 as usize) >= dfg.inst_count() {
                        self.errors.push(VerifyError::ValueDefMismatch {
                            value,
                            expected_def: format!("inst {} result {}", inst, result_idx),
                            found_def: "inst out of bounds".to_string(),
                        });
                        continue;
                    }
                    let inst_data = &dfg.inst_data(inst);
                    if inst_data.is_tombstone() {
                        if func.use_lists.use_count(value) > 0 {
                            self.errors.push(VerifyError::ValueDefMismatch {
                                value,
                                expected_def: format!("inst {} result {}", inst, result_idx),
                                found_def: "inst is deleted (Nop) but value is still used"
                                    .to_string(),
                            });
                        }
                    } else if result_idx as usize >= inst_data.results.len() {
                        // 与墓碑/块参数同构：结果被清空的**旧值**若已无使用者，
                        // 它是残留定义（不可观察），不是"活值定义错位"。
                        if func.use_lists.use_count(value) > 0 {
                            self.errors.push(VerifyError::ValueDefMismatch {
                                value,
                                expected_def: format!(
                                    "inst {} result {} (opcode {} produces {} results)",
                                    inst,
                                    result_idx,
                                    inst_data.opcode.mnemonic(),
                                    inst_data.results.len()
                                ),
                                found_def: "result index out of bounds but value is still used"
                                    .to_string(),
                            });
                        }
                    }
                }
                ValueDef::Param(block, param_idx) => {
                    if (block.0 as usize) >= dfg.block_count() {
                        self.errors.push(VerifyError::ValueDefMismatch {
                            value,
                            expected_def: format!("block {} param {}", block, param_idx),
                            found_def: "block out of bounds".to_string(),
                        });
                        continue;
                    }
                    let block_data = &dfg.block(block);
                    if param_idx as usize >= block_data.params.len() {
                        // 与 `ValueDef::Inst` 的墓碑容忍同构：**被删掉的块参数**（例如
                        // `block-param-coalesce` 做过 RAUW + `remove_block_param`）会留下一个
                        // **已无使用者**的残值，其 def 自然越界。只有"仍被使用"才是错误
                        //——此前这里硬报错，于是优化管线一跑就炸（v27 M5 账本第 8 条）。
                        if func.use_lists.use_count(value) > 0 {
                            self.errors.push(VerifyError::ValueDefMismatch {
                                value,
                                expected_def: format!(
                                    "block {} param {} (block has {} params)",
                                    block,
                                    param_idx,
                                    block_data.params.len()
                                ),
                                found_def: "param index out of bounds but value is still used"
                                    .to_string(),
                            });
                        }
                    }
                }
                ValueDef::AggConst(agg_id) => {
                    // 聚合常量值：常量池引用（越界防御）
                    if func.constants.agg(agg_id).is_none() {
                        self.errors.push(VerifyError::ValueDefMismatch {
                            value,
                            expected_def: format!("agg const {agg_id:?}"),
                            found_def: "aggregate id out of bounds".to_string(),
                        });
                    }
                }
                // 未定义引用占位（前向引用/故意未定义——合法,不校验）
                ValueDef::UndefNamed(_) => {}
            }
        }
    }

    /// Check that every use of a value is dominated by its definition.
    fn check_dominance(&mut self, func: &Function) {
        let entry = match func.entry_block {
            Some(e) => e,
            None => return,
        };

        // 使用 Function 的惰性支配树缓存（不再重复构建）
        let domtree = func.dominator_tree();
        if domtree.block_count() == 0 {
            return;
        }

        // For each instruction, check each operand
        for (inst, instruction) in func.dfg.insts() {
            let user_block = instruction.block;
            for &operand in &instruction.operands {
                // Find the defining block
                let def_block = match func.dfg.value_def(operand) {
                    // 聚合常量值：无定义块（常量），视为 entry（恒可达）
                    Some(ValueDef::AggConst(_)) => entry,
                    // 未定义引用占位：无定义块,视为 entry（恒可达——第二十九轮）
                    Some(ValueDef::UndefNamed(_)) => entry,
                    Some(ValueDef::Inst(def_inst, _)) => {
                        // Look up the instruction's block
                        func.dfg
                            .inst_data_opt(*def_inst)
                            .map(|i| i.block)
                            .unwrap_or(user_block)
                    }
                    Some(ValueDef::Param(def_block, _)) => *def_block,
                    None => continue, // undefined value — already reported
                };

                // Block params are defined at block entry and dominate
                // all instructions in that block. Skip self-dominance check.
                if def_block != user_block && !domtree.dominates(def_block, user_block) {
                    self.errors.push(VerifyError::DominanceViolation {
                        value: operand,
                        user: inst,
                        user_block,
                        def_block,
                    });
                }
            }
        }

        // Check terminator values（用专用错误变体，不再伪造 Inst(u32::MAX)）。
        // 异常边豁免：Invoke 的 unwind_args（异常路径传值）不受正常支配树约束——
        // unwind 边是隐式异常路径，其值不要求定义块支配 unwind 块（LLVM 语义）。
        for (block, _block_data) in func.dfg.blocks() {
            let vals: Vec<Value> =
                if let Some((_, args, _, _, normal_args, _, _)) = func.dfg.term_invoke(block) {
                    let mut v = args.to_vec();
                    v.extend_from_slice(normal_args);
                    v
                } else {
                    func.dfg.term_used_values(block)
                };
            for val in vals {
                let def_block = match func.dfg.value_def(val) {
                    Some(ValueDef::AggConst(_)) => entry,
                    Some(ValueDef::UndefNamed(_)) => entry,
                    Some(ValueDef::Inst(def_inst, _)) => func
                        .dfg
                        .inst_data_opt(*def_inst)
                        .map(|i| i.block)
                        .unwrap_or(entry),
                    Some(ValueDef::Param(def_block, _)) => *def_block,
                    None => continue,
                };

                if def_block != block && !domtree.dominates(def_block, block) {
                    self.errors.push(VerifyError::TerminatorDominanceViolation {
                        value: val,
                        inst: func
                            .dfg
                            .block_terminator(block)
                            .expect("终结符用值来自终结符指令"),
                        block,
                        def_block,
                    });
                }
            }
        }
    }

    /// 检查同块 SSA 位置序：指令使用某值前，其定义必须已出现
    /// （块参数视为块开头已定义）。块间支配由 [`Self::check_dominance`] 负责。
    fn check_inst_order(&mut self, func: &Function) {
        let dfg = &func.dfg;
        for (block, block_data) in dfg.blocks() {
            let mut defined: HashSet<Value> = block_data.param_values.iter().copied().collect();
            for &inst_id in &block_data.inst_order {
                let inst = match dfg.inst_data_opt(inst_id) {
                    Some(i) => i,
                    None => continue,
                };
                // 跳过已删除（Nop 墓碑）指令
                if inst.is_tombstone() {
                    continue;
                }
                // 结果数必须与 opcode 元数据一致（Store/Trap 无结果、overflow 双结果）。
                // Call 的结果由签名决定，InlineAsm 的结果由约束决定（在目标汇编
                // 展开时核对 in/out/inout）。这些变长操作不能套 opcode 的固定结果数。
                let expected_results = match inst.opcode {
                    Opcode::Call | Opcode::CallIndirect | Opcode::InlineAsm => inst.results.len(),
                    op => op.result_count() as usize,
                };
                if inst.results.len() != expected_results {
                    self.errors.push(VerifyError::ResultCountMismatch {
                        inst: inst_id,
                        opcode: inst.opcode.mnemonic().to_string(),
                        expected: expected_results,
                        found: inst.results.len(),
                    });
                }
                for &op in &inst.operands {
                    if defined.contains(&op) {
                        continue;
                    }
                    // 未在已定义集合中：若定义在同块（靠后位置）则为顺序违规；
                    // 跨块 use 由支配检查报告
                    if let Some(ValueDef::Inst(def_inst, _)) = dfg.value_def(op)
                        && dfg
                            .inst_data_opt(*def_inst)
                            .is_some_and(|d| d.block == block)
                    {
                        self.errors.push(VerifyError::InstOrderViolation {
                            value: op,
                            user: inst_id,
                            block,
                        });
                    }
                }
                for &r in &inst.results {
                    defined.insert(r);
                }
            }
        }
    }

    /// Check that non-void functions have Return on every path.
    fn check_path_termination(&mut self, func: &Function, types: Option<&TypeStore>) {
        // Skip void functions（签名来自校验入口的快照；None 时回退便捷口）。
        let void = match types {
            Some(store) => store.get_signature(func.signature).returns.is_empty(),
            None => func.return_types().is_empty(),
        };
        if void {
            return;
        }

        let entry = match func.entry_block {
            Some(e) => e,
            None => return,
        };

        // BFS from entry，收集所有可达块
        let mut visited = HashSet::new();
        let mut worklist = vec![entry];
        visited.insert(entry);

        while let Some(block) = worklist.pop() {
            for succ in func.dfg.block_successors(block) {
                if visited.insert(succ) {
                    worklist.push(succ);
                }
            }
        }

        // 可达且无后继的块必须终结于 Return（Unreachable 合法——显式死代码）
        for (block, _) in func.dfg.blocks() {
            if !visited.contains(&block) {
                continue; // unreachable blocks already reported
            }
            let kind = func.dfg.term_kind(block);
            let succs = func.dfg.block_successors(block);
            if succs.is_empty()
                && kind != Some(TermKind::Return)
                // 显式 unreachable 是合法死代码；
                // 从未设置终结符的块（`None`）是构建遗漏 → PathWithoutReturn
                // （`check_terminators` 另报 MissingTerminator，两处独立兜底）
                && kind != Some(TermKind::Unreachable)
                && kind != Some(TermKind::AsmBr)
            {
                self.errors
                    .push(VerifyError::PathWithoutReturn { last_block: block });
            }
        }
    }

    /// 墓碑规范形态（v3 S2/S6）：`is_tombstone()` 为真者不得仍带 operands/
    /// immediates/附件——墓碑化只有一条实现，手写"只把 opcode 改成 Nop"会留下
    /// 陈旧状态（dump/诊断会看到"删了却还带 TBAA/融合标签"）。
    fn check_tombstones(&mut self, dfg: &DataFlowGraph) {
        // 用**原始 arena** 迭代：insts() 会跳过墓碑，校验器必须看到全部
        for (inst_id, inst) in dfg.all_insts() {
            if !inst.is_tombstone() {
                continue;
            }
            let bad: [(&str, bool); 5] = [
                ("operands", !inst.operands.is_empty()),
                ("immediates", !inst.immediates.is_empty()),
                ("metadata", !inst.metadata().is_empty()),
                ("param_attrs", !inst.param_attrs.is_empty()),
                ("call", inst.call.is_some()),
            ];
            for (what, is_bad) in bad {
                if is_bad {
                    self.errors.push(VerifyError::TombstoneNotCanonical {
                        inst: inst_id,
                        what: what.to_string(),
                    });
                }
            }
        }
    }

    // 说明：这里**没有**"缓存陈旧"检查了（v3 S6 后续，2026-09-16）。
    //
    // 上一片加的 `AnalysisCacheStale` 是 `OnceLock` 时代的补丁：缓存一旦初始化就
    // 只能靠调用方记得失效，校验器只能事后重算比对来抓漏网。现在缓存槽按
    // `crate::analysis::AnalysisRevision` 自校验（结构修订号由 DFG 在块增删 /
    // 终结符写入 / 终结符墓碑化时前进），过期即重算并返回快照 ⇒ **陈旧结果不可能
    // 被读到**，"忘了失效"不再是缺陷；检查与错误码一并删除（错误码 32 → 31）。
}

impl Default for Verifier {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::builder::FunctionBuilder;
    use crate::ir::inst_flags::InstFlags;
    use crate::ir::opcode::IntCC;
    use crate::ir::types::{FunctionSignature, TypeContext};
    use smallvec::SmallVec;

    /// 墓碑规范形态：置了 `tombstone` 却留着附件/操作数 → `TombstoneNotCanonical`。
    ///
    /// 只能 crate 内构造（字段 `pub(crate)`，crate 外没有"伪墓碑"这条路）。
    #[test]
    fn test_non_canonical_tombstone_reported() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("t", ctx.clone(), sig);
        let (_entry, _) = fb.create_entry_block();
        let v = fb.constant(7i32);
        fb.ret(&[v]);
        let mut func = fb.finish().expect("build");

        let inst = func
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::Iconst)
            .map(|(id, _)| id)
            .expect("iconst");
        {
            let i = func.dfg.inst_mut(inst);
            i.tombstone = true; // 绕过唯一实现：内容/附件原样留着
        }

        let mut verifier = Verifier::with_ctx(ctx);
        let errs = verifier.verify(&func).expect_err("伪墓碑必须上报");
        assert!(
            errs.iter().any(|e| matches!(
                e,
                VerifyError::TombstoneNotCanonical { inst: i, what } if *i == inst && what == "immediates"
            )),
            "应报 TombstoneNotCanonical(immediates)：{errs:?}"
        );
    }

    #[test]
    fn test_verify_valid_function() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        assert!(verifier.verify(&func).is_ok());
    }

    #[test]
    fn test_verify_undefined_value() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();

        // Manually create an instruction with an undefined value
        let bad_val = Value(999);
        fb.func.dfg.make_inst(
            Opcode::Iadd,
            entry,
            smallvec::smallvec![bad_val, bad_val],
            SmallVec::new(),
            &[TypeId::I32],
            InstFlags::NONE,
        );

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&fb.func);
        assert!(result.is_err());
    }

    #[test]
    fn test_verify_branch_condition() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[(ctx.i32_ty(), "x")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, params) = fb.create_entry_block();
        let then_blk = fb.create_block();
        let else_blk = fb.create_block();
        let (merge_blk, _mp) = fb.create_block_with_params(&[(ctx.i32_ty(), "r")]);
        {
            fb.switch_to_block(entry);
            let cond = fb.icmp(IntCC::Sgt, params[0], params[0]);
            fb.branch(cond, then_blk, &[], else_blk, &[]);
        }
        {
            fb.switch_to_block(then_blk);
            fb.jump(merge_blk, &[params[0]]);
        }
        {
            fb.switch_to_block(else_blk);
            fb.jump(merge_blk, &[params[0]]);
        }
        {
            let merge_params = fb.func.dfg.block_param_values(merge_blk).to_vec();
            fb.switch_to_block(merge_blk);
            fb.ret(&[merge_params[0]]);
        }

        let mut verifier = Verifier::with_ctx(ctx.clone());
        assert!(verifier.verify(&fb.func).is_ok());
    }

    #[test]
    fn test_verify_type_mismatch_binary_ops() {
        let ctx = TypeContext::new();
        let sig =
            FunctionSignature::new(&[(ctx.i32_ty(), "x"), (ctx.f64_ty(), "y")], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, params) =
            fb.create_block_with_params(&[(TypeId::I32, "x"), (TypeId::F64, "y")]);
        fb.switch_to_block(entry);
        // builder 的 iadd 在 upcast 阶段即拒绝 i32/f64 混合（upcast 返回 None → panic），
        // 无法用于构造非法 IR；直接 make_inst 绕过 builder 检查，
        // 由 verify 的 check_operand_types 检测操作数类型不匹配。
        fb.func.dfg.make_inst(
            Opcode::Iadd,
            entry,
            smallvec::smallvec![params[0], params[1]],
            SmallVec::new(),
            &[TypeId::I32],
            InstFlags::NONE,
        );
        fb.ret(&[params[0]]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "type mismatch should be detected");
    }

    /// select cond 非 bool、sext 同位宽、icmp 操作数非整型、load 地址非指针
    /// —— 新增语义检查应各自报对应错误。
    #[test]
    fn test_verify_opcode_semantics() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let a = fb.constant(1i32);
        let c = fb.constant(2i32);
        let f = fb.const_float(1.5f64.to_bits(), TypeId::F64);
        let f2 = fb.const_float(2.5f64.to_bits(), TypeId::F64);
        fb.ret(&[a]);

        // 1) select cond 用 i32 → SelectCondNotBool
        fb.func.dfg.make_inst(
            Opcode::Select,
            entry,
            smallvec::smallvec![a, a, c],
            SmallVec::new(),
            &[TypeId::I32],
            InstFlags::NONE,
        );
        // 2) sext i64 → i64（同位宽）→ ConversionBitWidthMismatch
        let i64v = fb.func.dfg.make_inst(
            Opcode::Iconst,
            entry,
            smallvec::smallvec![],
            smallvec::smallvec![Immediate::Const(fb.func.constants.intern_int(1, 64))],
            &[TypeId::I64],
            InstFlags::NONE,
        );
        let i64r = fb.func.dfg.inst_results(i64v)[0];
        fb.func.dfg.make_inst(
            Opcode::Sextend,
            entry,
            smallvec::smallvec![i64r],
            SmallVec::new(),
            &[TypeId::I64],
            InstFlags::NONE,
        );
        // 3) icmp 操作数 float → IcmpOperandNotInt
        let _ = f;
        let _ = f2;
        fb.func.dfg.make_inst(
            Opcode::Icmp,
            entry,
            smallvec::smallvec![f, f2],
            smallvec::smallvec![crate::ir::immediate::Immediate::IntCC(
                crate::ir::opcode::IntCC::Sgt
            )],
            &[TypeId::BOOL],
            InstFlags::NONE,
        );
        // 4) load 地址非指针（i32）→ LoadAddrNotPointer
        fb.func.dfg.make_inst(
            Opcode::Load,
            entry,
            smallvec::smallvec![a],
            SmallVec::new(),
            &[TypeId::I32],
            InstFlags::NONE,
        );

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let errs = verifier.verify(&fb.func).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::SelectCondNotBool { .. })),
            "select cond: {:?}",
            errs
        );
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::ConversionBitWidthMismatch { .. })),
            "sext width: {:?}",
            errs
        );
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::IcmpOperandNotInt { .. })),
            "icmp category: {:?}",
            errs
        );
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::LoadAddrNotPointer { .. })),
            "load addr: {:?}",
            errs
        );
    }

    #[test]
    fn test_verify_operand_count_mismatch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();

        // Manually create iadd with too few operands
        let v = fb.constant(1i32);
        let _inst = fb.func.dfg.make_inst(
            Opcode::Iadd,
            entry,
            smallvec::smallvec![v], // only 1 operand, but iadd expects 2
            SmallVec::new(),
            &[TypeId::I32],
            InstFlags::NONE,
        );
        // Add ret to avoid PathWithoutReturn error
        let r = fb.constant(0i32);
        fb.ret(&[r]);

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&fb.func);
        assert!(result.is_err(), "operand count mismatch should be detected");
    }

    #[test]
    fn test_verify_return_type_mismatch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty(), ctx.f64_ty()]); // 2 returns
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]); // only 1 return value, but signature expects 2
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "return type mismatch should be detected");
    }

    #[test]
    fn test_verify_block_param_count_mismatch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        let (target, _) = fb.create_block_with_params(&[(TypeId::I32, "x"), (TypeId::I32, "y")]); // 2 params

        fb.switch_to_block(entry);
        fb.jump(target, &[]); // 0 args → should be 2
        fb.switch_to_block(target);
        let r = fb.constant(0i32);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            result.is_err(),
            "block param count mismatch should be detected"
        );
    }

    #[test]
    fn test_verify_unreachable_block() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        let orphan = fb.create_block(); // created but never targeted
        // 孤儿块带指令（非空死块——P0-14 后只有近空死 merge 豁免，
        // 带指令的不可达块仍是错误）
        fb.switch_to_block(orphan);
        let dead1 = fb.constant(1i32);
        let dead2 = fb.constant(2i32);
        let _ = (dead1, dead2);
        fb.unreachable();

        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "unreachable block should be detected");
    }

    #[test]
    fn test_verify_vconst_size_mismatch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        // <4 x f32> 应为 16 字节，恶意只给 8 字节（2 lane）——
        // 直接 emit 绕过 vconst_bytes 的 debug_assert 长度校验
        let ty = ctx.vector_ty(ctx.f32_ty(), 4);
        let cid = fb
            .func
            .constants
            .intern_vector(&[0u8; 8], Endianness::Little);
        let v = fb.emit1(
            crate::Opcode::Vconst,
            vec![],
            vec![crate::Immediate::Const(cid)],
            ty,
            crate::InstFlags::NONE,
        );
        fb.ret(&[v]); // 类型不匹配？ret 检查会拦——先不 ret 类型，用 i32 返回
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::InvalidImmediate { .. }))),
            "vconst size mismatch should be reported, got: {result:?}"
        );
    }

    #[test]
    fn test_verify_fpext_wrong_direction() {
        // fpext 应扩展（src 位宽 < dst）；反向（double→float）报
        // ConversionBitWidthMismatch
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.f32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let d = fb.const_float(1.0f64.to_bits(), ctx.f64_ty());
        let v = fb.fpext(d, ctx.f32_ty()); // 错误方向：f64 → f32
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::ConversionBitWidthMismatch { .. }))),
            "fpext wrong direction should be reported, got: {result:?}"
        );
    }

    #[test]
    fn test_verify_ptrtoint_src_not_ptr() {
        // ptrtoint 的源必须是指针；整数源报 ConversionBitWidthMismatch
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i64_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let a = fb.const_int(42, ctx.i64_ty());
        let v = fb.ptrtoint(a, ctx.i64_ty()); // 源是 i64 非指针
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::ConversionBitWidthMismatch { .. }))),
            "ptrtoint with non-ptr src should be reported, got: {result:?}"
        );
    }

    #[test]
    fn test_verify_arith_flag_misuse() {
        // nsw 用在非 add/sub/mul/shl（如 and）→ InvalidImmediate；
        // exact 用在非 div/shift（如 add）→ InvalidImmediate
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let a = fb.const_int(1, ctx.i32_ty());
        let b = fb.const_int(2, ctx.i32_ty());
        let v = fb.emit1(
            crate::Opcode::Iadd,
            vec![a, b],
            vec![],
            ctx.i32_ty(),
            crate::InstFlags::EXACT, // exact 对 add 非法
        );
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::InvalidImmediate { .. }))),
            "exact on add should be reported, got: {result:?}"
        );
    }

    #[test]
    fn test_verify_cmpxchg_bad_failure_ordering() {
        // cmpxchg 失败序不能是 release/acq_rel（LLVM LangRef）
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let p = fb.alloca(ctx.i32_ty(), 1);
        let c = fb.const_int(1, ctx.i32_ty());
        let n = fb.const_int(2, ctx.i32_ty());
        let v = fb.cmpxchg(
            p,
            c,
            n,
            crate::ir::opcode::Ordering::AcquireRelease,
            crate::ir::opcode::Ordering::AcquireRelease,
            false,
        );
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            matches!(result, Err(ref e) if e.iter().any(|x| matches!(x, VerifyError::InvalidImmediate { .. }))),
            "cmpxchg release failure ordering should be reported, got: {result:?}"
        );
    }

    #[test]
    fn test_verify_result_count_mismatch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        let addr = fb.stack_addr(0);
        fb.store(v, addr); // Store 无结果
        fb.ret(&[]);
        // 恶意：给 store 指令错误地附加一个结果值
        let store_id = {
            let insts = &fb.func.dfg.insts;
            insts
                .iter()
                .position(|i| matches!(i.opcode, Opcode::Store))
                .map(|p| Inst(p as u32))
                .unwrap()
        };
        fb.func.dfg.inst_mut(store_id).results.push(v);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "result count mismatch should be detected");
        let errors = result.unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, VerifyError::ResultCountMismatch { .. })),
            "expected ResultCountMismatch, got: {errors:?}"
        );
    }

    #[test]
    fn test_verify_dominance_violation() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        let blk_a = fb.create_block();
        let blk_b = fb.create_block();

        // Set up proper CFG: entry → blk_a or blk_b
        fb.switch_to_block(entry);
        let c = fb.constant(1i32);
        fb.branch(c, blk_a, &[], blk_b, &[]);

        // Create a value in blk_a
        fb.switch_to_block(blk_a);
        let val_a = fb.constant(1i32);
        fb.jump(blk_b, &[]);

        fb.switch_to_block(blk_b);
        let r = fb.constant(0i32);
        fb.ret(&[r]);
        let mut func = fb.finish().expect("build");

        // Corrupt: use val_a in entry (defined in blk_a) — dominance violation
        func.dfg.make_inst(
            Opcode::Iadd,
            entry,
            smallvec::smallvec![val_a, val_a],
            SmallVec::new(),
            &[TypeId::I32],
            InstFlags::NONE,
        );

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "dominance violation should be detected");
    }

    #[test]
    fn test_verify_block_arg_type_mismatch_error() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.f64_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        // Target block expects f64 param
        let (target, _) = fb.create_block_with_params(&[(TypeId::F64, "x")]);

        fb.switch_to_block(entry);
        // Jump with i32 value — type mismatch: expect f64, found i32
        let val = fb.constant(1i32);
        fb.jump(target, &[val]);

        fb.switch_to_block(target);
        let r = fb.constant(0.0f64);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            result.is_err(),
            "block arg type mismatch should be detected"
        );
        // Verify the specific error
        if let Err(ref errors) = result {
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e, VerifyError::BlockArgTypeMismatch { .. })),
                "expected BlockArgTypeMismatch, got: {:?}",
                errors
            );
        }
    }

    #[test]
    fn test_verify_block_arg_type_match_pass() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        // Target block expects i32 param
        let (target, _) = fb.create_block_with_params(&[(TypeId::I32, "x")]);

        fb.switch_to_block(entry);
        let val = fb.constant(1i32);
        fb.jump(target, &[val]); // correct type

        fb.switch_to_block(target);
        fb.ret(&[val]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        // Correct param count and type should pass
        assert!(
            verifier.verify(&func).is_ok(),
            "correct jump args should pass"
        );
    }

    #[test]
    fn test_verify_return_value_type_mismatch() {
        // 签名返回 i32，但 ret 传 i64 → ReturnValueTypeMismatch
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i64);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let errs = verifier.verify(&func).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::ReturnValueTypeMismatch { .. })),
            "expected ReturnValueTypeMismatch, got: {:?}",
            errs
        );
    }

    #[test]
    fn test_verify_return_value_type_match_pass() {
        // 签名返回 i32，ret 传 i32 → 通过（类型匹配）
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        assert!(verifier.verify(&func).is_ok());
    }

    #[test]
    fn test_verify_inst_order_violation() {
        // 同块内 use 出现在定义之后（删除定义指令制造悬空 use）
        // → InstOrderViolation
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (entry, _) = fb.create_entry_block();
        fb.switch_to_block(entry);
        let a = fb.constant(1i32);
        let v1 = fb.iadd(a, a);
        let v2 = fb.iadd(v1, a);
        fb.ret(&[v2]);

        // 删除 v1 的定义指令 → v2 的 use 悬空（同块、定义在后）
        let def_inst = match fb.func.dfg.value_def(v1) {
            Some(ValueDef::Inst(i, _)) => *i,
            _ => panic!("v1 should be inst-defined"),
        };
        fb.func.dfg.remove_inst(def_inst);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let errs = verifier.verify(&func).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| matches!(e, VerifyError::InstOrderViolation { .. })),
            "expected InstOrderViolation, got: {:?}",
            errs
        );
    }

    #[test]
    fn test_verify_multiple_entry_blocks() {
        // Create a function with two blocks that have no predecessors
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        let floating = fb.create_block(); // never targeted by any block

        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]);

        fb.switch_to_block(floating);
        let r1 = fb.constant(0i32);
        let r2 = fb.constant(1i32);
        let r = fb.iadd(r1, r2);
        fb.ret(&[r]);
        let func = fb.finish().expect("build");

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        // floating has no predecessors → should be detected as unreachable or multiple entry
        assert!(
            result.is_err(),
            "multiple entry-like blocks should be detected"
        );
    }

    #[test]
    fn test_verify_value_def_mismatch() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let mut func = fb.finish().expect("build");

        // Corrupt the DFG: add a value that points to a non-existent inst
        func.dfg.values.push(crate::ir::dfg::ValueData {
            def: crate::ir::dfg::ValueDef::Inst(Inst(99999), 0),
            ty: TypeId::I32,
        });

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "value def mismatch should be detected");
    }

    #[test]
    fn test_verify_jump_to_nonexistent_block() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let entry = fb.create_block();
        let real_blk = fb.create_block();
        fb.switch_to_block(entry);
        fb.jump(real_blk, &[]);
        fb.switch_to_block(real_blk);
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let mut func = fb.finish().expect("build");

        // Corrupt: set Jump target to a non-existent block
        func.jump(entry, Block(999), []);

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(
            result.is_err(),
            "jump to nonexistent block should be detected"
        );
    }

    #[test]
    fn test_verify_use_list_inconsistency() {
        let ctx = TypeContext::new();
        let sig = FunctionSignature::new(&[], &[ctx.i32_ty()]);
        let mut fb = FunctionBuilder::new("test", ctx.clone(), sig);
        let (_entry, _) = fb.create_entry_block();
        let v = fb.constant(42i32);
        fb.ret(&[v]);
        let mut func = fb.finish().expect("build");

        // Corrupt: add a bogus use entry referencing a non-existent inst
        func.use_lists.record_inst(Inst(99999), &[v]);

        let mut verifier = Verifier::with_ctx(ctx.clone());
        let result = verifier.verify(&func);
        assert!(result.is_err(), "use-list inconsistency should be detected");
        if let Err(ref errors) = result {
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e, VerifyError::UseListInconsistency { .. })),
                "expected UseListInconsistency, got: {:?}",
                errors
            );
        }
    }
}
