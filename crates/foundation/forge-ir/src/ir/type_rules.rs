//! 逐指令**类型规则**的实现（规则本身声明在 `ops.toml` 的 `type_rule`）。
//!
//! 这里只放可由类型分类视图判定的形状规则。`verify.rs` 用它校验指令，
//! 比较构造器和文本解析也复用它检查操作数及推导谓词形状：
//!
//! - [`TypeRule::BinopSame`]：前两个值操作数同类型、且非聚合
//! - [`TypeRule::Same3`]：三个操作数同类型
//! - [`TypeRule::IntUnary`]/[`TypeRule::ByteReverse`]：同型整数，字节反转还要求整字节位宽
//! - [`TypeRule::IntShift`]：两个整数，量可独立位宽，结果与源值同型
//! - [`TypeRule::CmpInt`]/[`TypeRule::CmpFloat`]：同类型、类别及逐 lane 的 i1 结果
//! - [`TypeRule::Select`]：cond 为 bool、两分支同类型、结果同分支类型
//!
//! 需要对象布局、签名或指令附加信息的族（`Convert`/`Load`/`Store`/`Call*`）
//! 留在 `verify.rs`，不由这里只含操作数与结果类型的接口判定。

use crate::TypeId;
use crate::ir::comparison::ComparisonShape;
use crate::ir::opcode::{Opcode, TypeRule};

/// 形状规则违规（与具体错误类型无关——由调用方决定报错还是 panic）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeViolation {
    IntegerRequired {
        found: TypeId,
    },
    WholeBytesRequired {
        bits: u32,
    },
    /// 两个（或三个）操作数类型不一致。
    OperandTypeMismatch {
        expected: TypeId,
        found: TypeId,
    },
    /// 操作数是聚合类型（算术/比较不接受聚合）。
    NotScalar {
        found: TypeId,
    },
    /// `select` 的条件不是 bool。
    CondNotBool {
        found: TypeId,
    },
    /// 结果类型与要求的不一致。
    ResultTypeMismatch {
        expected: TypeId,
        found: TypeId,
    },
    /// 比较指令的操作数类别不对（`want_int` = 需要整型）。
    CompareClass {
        want_int: bool,
    },
    /// 比较结果必须逐 lane 对应操作数，元素始终是 i1。
    CompareResult {
        expected: ComparisonShape,
        found: TypeId,
    },
}

/// **类型分类视图**：形状规则所需的类型类别和有效位宽。
///
/// 引入它的原因（v27 M5 · 任意位宽整数）：`TypeId::is_int` 是**内建类型枚举**的固定表，
/// 看不到 `int_ty(3)`/`int_ty(1024)` 这类任意位宽类型；有类型上下文时必须走
/// `TypeStore` 判定（`TypeEntry::Int { bits }`），否则 `i3` 的 `iadd`/`icmp` 会被误判
/// 成"非整数"。
///
/// 三个实现：
/// - `TypeStore`（及其 `&TypeStore`）：**权威**判定，支持任意位宽；
/// - `Option<&TypeStore>`：`Some` ⇒ store；`None` ⇒ 内建兜底（verifier 在无 store 时）；
/// - `()`：只识别内建标量的视图，供无类型表的调用者与单测使用。
pub trait TypeClassView {
    fn comparison_shape(&self, t: TypeId) -> (ComparisonShape, TypeId) {
        (ComparisonShape::Scalar, t)
    }
    fn scalar_bits(&self, t: TypeId) -> Option<u32>;
    fn is_aggregate(&self, t: TypeId) -> bool;
    fn is_int(&self, t: TypeId) -> bool;
    fn is_float(&self, t: TypeId) -> bool;
    /// 该类型是不是指针（`binop_ptr_off` 需要它判「指针 + 字节偏移」）。
    fn is_ptr(&self, t: TypeId) -> bool;
}

impl TypeClassView for crate::ir::types::TypeStore {
    fn comparison_shape(&self, t: TypeId) -> (ComparisonShape, TypeId) {
        ComparisonShape::of(self, t)
    }
    fn scalar_bits(&self, t: TypeId) -> Option<u32> {
        crate::ir::types::TypeStore::scalar_bits(self, t)
    }
    fn is_aggregate(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_aggregate(self, t)
    }
    fn is_int(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_int(self, t)
    }
    fn is_float(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_float(self, t)
    }
    fn is_ptr(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_ptr(self, t)
    }
}

impl TypeClassView for &crate::ir::types::TypeStore {
    fn comparison_shape(&self, t: TypeId) -> (ComparisonShape, TypeId) {
        ComparisonShape::of(self, t)
    }
    fn scalar_bits(&self, t: TypeId) -> Option<u32> {
        crate::ir::types::TypeStore::scalar_bits(self, t)
    }
    fn is_aggregate(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_aggregate(self, t)
    }
    fn is_int(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_int(self, t)
    }
    fn is_float(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_float(self, t)
    }
    fn is_ptr(&self, t: TypeId) -> bool {
        crate::ir::types::TypeStore::is_ptr(self, t)
    }
}

impl TypeClassView for Option<&crate::ir::types::TypeStore> {
    fn comparison_shape(&self, t: TypeId) -> (ComparisonShape, TypeId) {
        self.map(|types| ComparisonShape::of(types, t))
            .unwrap_or((ComparisonShape::Scalar, t))
    }
    fn scalar_bits(&self, t: TypeId) -> Option<u32> {
        match self {
            Some(store) => store.scalar_bits(t),
            None => t.builtin_scalar_bits(),
        }
    }
    fn is_aggregate(&self, t: TypeId) -> bool {
        match self {
            Some(store) => crate::ir::types::TypeStore::is_aggregate(store, t),
            None => false,
        }
    }
    fn is_int(&self, t: TypeId) -> bool {
        match self {
            Some(store) => crate::ir::types::TypeStore::is_int(store, t),
            None => t.is_int(),
        }
    }
    fn is_float(&self, t: TypeId) -> bool {
        match self {
            Some(store) => crate::ir::types::TypeStore::is_float(store, t),
            None => t.is_float(),
        }
    }
    fn is_ptr(&self, t: TypeId) -> bool {
        match self {
            Some(store) => crate::ir::types::TypeStore::is_ptr(store, t),
            None => t == TypeId::PTR,
        }
    }
}

impl TypeClassView for () {
    fn scalar_bits(&self, t: TypeId) -> Option<u32> {
        t.builtin_scalar_bits()
    }
    fn is_aggregate(&self, _t: TypeId) -> bool {
        false
    }
    fn is_int(&self, t: TypeId) -> bool {
        t.is_int()
    }
    fn is_float(&self, t: TypeId) -> bool {
        t.is_float()
    }
    fn is_ptr(&self, t: TypeId) -> bool {
        t == TypeId::PTR
    }
}

/// 按 `type_rule` 检查形状；返回全部违规（空 = 通过）。
///
/// `operand_tys[i]` 为 `None` 表示该操作数类型未知（未解析）——与 verifier 的
/// 既有行为一致：**未知则跳过对应检查**，不误报。
///
/// `view`：类型分类视图（见 [`TypeClassView`]）。有 `TypeStore` 时传它，任意位宽都能正确分类。
pub fn check_shape(
    opcode: Opcode,
    operand_tys: &[Option<TypeId>],
    result_ty: Option<TypeId>,
    view: &dyn TypeClassView,
) -> Vec<ShapeViolation> {
    let mut out = Vec::new();
    let two = || -> Option<(TypeId, TypeId)> {
        match (
            operand_tys.first().copied().flatten(),
            operand_tys.get(1).copied().flatten(),
        ) {
            (Some(a), Some(b)) => Some((a, b)),
            _ => None,
        }
    };
    match opcode.type_rule() {
        TypeRule::IntShift => {
            for ty in operand_tys.iter().take(2).flatten() {
                if !view.is_int(*ty) {
                    out.push(ShapeViolation::IntegerRequired { found: *ty });
                }
            }
            if let (Some(src), Some(dst)) = (operand_tys.first().copied().flatten(), result_ty)
                && src != dst
            {
                out.push(ShapeViolation::ResultTypeMismatch {
                    expected: src,
                    found: dst,
                });
            }
        }
        TypeRule::IntUnary | TypeRule::ByteReverse => {
            if let Some(ty) = operand_tys.first().copied().flatten() {
                if !view.is_int(ty) {
                    out.push(ShapeViolation::IntegerRequired { found: ty });
                }
                if let Some(rt) = result_ty
                    && rt != ty
                {
                    out.push(ShapeViolation::ResultTypeMismatch {
                        expected: ty,
                        found: rt,
                    });
                }
                if opcode.type_rule() == TypeRule::ByteReverse
                    && let Some(bits) = view.scalar_bits(ty)
                    && !bits.is_multiple_of(8)
                {
                    out.push(ShapeViolation::WholeBytesRequired { bits });
                }
            }
        }
        TypeRule::None
        | TypeRule::Convert
        | TypeRule::CmpxchgPair
        | TypeRule::Load
        | TypeRule::Store
        | TypeRule::Call
        | TypeRule::CallIndirect => {}
        TypeRule::BinopPtrOff => {
            // 指针算术按**字节偏移**表达（本 IR 的约定：`add ptr, i64` 等价
            // `getelementptr i8`）。三种合法形状：
            //   ① 两操作数同类型（普通整数加法）；
            //   ② 结果为指针：一个指针操作数 + 一个整数操作数（偏移）；
            // 其余一律违规。
            if let Some((a, b)) = two() {
                let result_is_ptr = result_ty.is_some_and(|t| view.is_ptr(t));
                let ptr_int = result_is_ptr
                    && ((view.is_ptr(a) && view.is_int(b)) || (view.is_int(a) && view.is_ptr(b)));
                if a != b && !ptr_int {
                    out.push(ShapeViolation::OperandTypeMismatch {
                        expected: a,
                        found: b,
                    });
                }
                for t in [a, b] {
                    if view.is_aggregate(t) {
                        out.push(ShapeViolation::NotScalar { found: t });
                    }
                }
            }
        }
        TypeRule::BinopSame => {
            if let Some((a, b)) = two() {
                if a != b {
                    out.push(ShapeViolation::OperandTypeMismatch {
                        expected: a,
                        found: b,
                    });
                }
                for t in [a, b] {
                    if view.is_aggregate(t) {
                        out.push(ShapeViolation::NotScalar { found: t });
                    }
                }
            }
        }
        TypeRule::Same3 => {
            let tys: Vec<TypeId> = operand_tys.iter().take(3).filter_map(|t| *t).collect();
            if tys.len() == 3 && (tys[0] != tys[1] || tys[0] != tys[2]) {
                out.push(ShapeViolation::OperandTypeMismatch {
                    expected: tys[0],
                    found: tys[2],
                });
            }
        }
        TypeRule::CmpInt | TypeRule::CmpFloat => {
            if let Some((a, b)) = two() {
                if a != b {
                    out.push(ShapeViolation::OperandTypeMismatch {
                        expected: a,
                        found: b,
                    });
                }
                let want_int = opcode.type_rule() == TypeRule::CmpInt;
                let (shape, a) = view.comparison_shape(a);
                let (_, b) = view.comparison_shape(b);
                if let Some(result) = result_ty {
                    let (result_shape, elem) = view.comparison_shape(result);
                    if result_shape != shape || elem != TypeId::BOOL {
                        out.push(ShapeViolation::CompareResult {
                            expected: shape,
                            found: result,
                        });
                    }
                }
                // **`icmp` 也允许比较指针**：`ptr < ptr`（切片迭代器的边界判断、
                // 指针区间判定）在本 IR 里就是同宽无符号比较，后端按 GPR 比较即可。
                // 此前只认 `is_int`（而 `TypeStore::is_int(ptr) == false`）⇒
                // 指针比较被判 `IcmpOperandNotInt`（v27 M6 实测：`for v in &data[1..4]`
                // 在 `-O` 下编译失败）。
                let both_ptr = view.is_ptr(a) && view.is_ptr(b);
                let ok = if want_int {
                    (view.is_int(a) && view.is_int(b)) || both_ptr
                } else {
                    view.is_float(a) && view.is_float(b)
                };
                if !ok {
                    out.push(ShapeViolation::CompareClass { want_int });
                }
            }
        }
        TypeRule::Select => {
            if let Some(t) = operand_tys.first().copied().flatten()
                && t != TypeId::BOOL
            {
                out.push(ShapeViolation::CondNotBool { found: t });
            }
            if let (Some(t1), Some(t2)) = (
                operand_tys.get(1).copied().flatten(),
                operand_tys.get(2).copied().flatten(),
            ) {
                if t1 != t2 {
                    out.push(ShapeViolation::OperandTypeMismatch {
                        expected: t1,
                        found: t2,
                    });
                }
                if let Some(rt) = result_ty
                    && rt != t1
                {
                    out.push(ShapeViolation::ResultTypeMismatch {
                        expected: t1,
                        found: rt,
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::opcode::Opcode;

    fn viol(op: Opcode, ops: &[Option<TypeId>], res: Option<TypeId>) -> Vec<ShapeViolation> {
        check_shape(op, ops, res, &())
    }

    #[test]
    fn binop_same_accepts_equal_types_and_rejects_mismatch() {
        let i32ty = TypeId::I32;
        let i64ty = TypeId::I64;
        assert!(viol(Opcode::Iadd, &[Some(i32ty), Some(i32ty)], Some(i32ty)).is_empty());
        assert_eq!(
            viol(Opcode::Iadd, &[Some(i32ty), Some(i64ty)], Some(i32ty)),
            vec![ShapeViolation::OperandTypeMismatch {
                expected: i32ty,
                found: i64ty
            }]
        );
        // 未知操作数类型不误报
        assert!(viol(Opcode::Iadd, &[Some(i32ty), None], Some(i32ty)).is_empty());
    }

    #[test]
    fn cmp_class_is_checked() {
        assert!(
            viol(
                Opcode::Icmp,
                &[Some(TypeId::F32), Some(TypeId::F32)],
                Some(TypeId::BOOL)
            )
            .contains(&ShapeViolation::CompareClass { want_int: true })
        );
        assert!(
            viol(
                Opcode::Fcmp,
                &[Some(TypeId::I32), Some(TypeId::I32)],
                Some(TypeId::BOOL)
            )
            .contains(&ShapeViolation::CompareClass { want_int: false })
        );
        assert!(
            viol(
                Opcode::Fcmp,
                &[Some(TypeId::F32), Some(TypeId::F32)],
                Some(TypeId::BOOL)
            )
            .is_empty()
        );
    }

    #[test]
    fn select_checks_cond_and_branches() {
        let t = TypeId::I32;
        let v = viol(Opcode::Select, &[Some(t), Some(t), Some(t)], Some(t));
        assert!(v.contains(&ShapeViolation::CondNotBool { found: t }));
        assert!(
            viol(
                Opcode::Select,
                &[Some(TypeId::BOOL), Some(t), Some(t)],
                Some(t)
            )
            .is_empty()
        );
        assert_eq!(
            viol(
                Opcode::Select,
                &[Some(TypeId::BOOL), Some(t), Some(TypeId::I64)],
                Some(t)
            )
            .len(),
            1
        );
    }

    #[test]
    fn rules_without_shape_checks_are_silent() {
        // 转换/内存/调用族在 verify.rs（需要类型上下文），这里不报
        for op in [Opcode::Sextend, Opcode::Load, Opcode::Call, Opcode::Nop] {
            assert!(
                viol(
                    op,
                    &[Some(TypeId::I32), Some(TypeId::I64)],
                    Some(TypeId::I32)
                )
                .is_empty()
            );
        }
    }
}
