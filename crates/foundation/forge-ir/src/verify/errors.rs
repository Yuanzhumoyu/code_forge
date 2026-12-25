//! IR 验证器 — 检查 SSA 属性、类型一致性、CFG 完整性。

use crate::entity::*;
use crate::error::IrError;
use crate::ir::opcode::{ConvertRule, TypeClass, WidthRule};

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
pub(super) fn conversion_expectation(
    rule: &ConvertRule,
    src_ty: TypeId,
    dst_ty: TypeId,
) -> (String, String) {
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
