//! JIT 绑定的目标类型与函数签名描述。
//!
//! ABI 描述只用于拒绝不匹配签名，不证明任意机器码满足 Rust 的内存和值有效性规则。
//! bool、char、NonNull 和用户枚举等约束由 unsafe 执行点的调用者承担。

use crate::{
    TargetSpec,
    pipeline::signature::{JitSigShape, JitType},
};
use std::ptr::NonNull;

/// Rust 类型 → 目标无关的 [`JitType`] 描述。
///
/// `usize`/指针等按
/// [`TargetSpec`] 解析（产物自己的指针位宽），不读宿主 `cfg`。
///
/// # Safety
/// 实现者必须保证该 Rust 类型按平台 C ABI 传递时与返回的 `JitType` 同构。
///
/// 原始指针的 Option 还需区分 None 和 Some(null)，不能声明为单指针 ABI：
///
/// ```compile_fail,E0277
/// use forge_codegen::jit::JitValue;
/// fn requires_value<T: JitValue>() {}
/// requires_value::<Option<*const u8>>();
/// ```
///
/// ```compile_fail,E0277
/// use forge_codegen::jit::JitValue;
/// fn requires_value<T: JitValue>() {}
/// requires_value::<Option<*mut u8>>();
/// ```
pub unsafe trait JitValue: 'static {
    fn jit_type(target: &TargetSpec) -> JitType;
}

macro_rules! scalar_values {
    ($($t:ty => $val:expr),* $(,)?) => {
        $(
            unsafe impl JitValue for $t {
                fn jit_type(_target: &TargetSpec) -> JitType {
                    $val
                }
            }
        )*
    };
}

scalar_values! {
    u8 => JitType::Int { bits: 8 }, i8 => JitType::Int { bits: 8 },
    u16 => JitType::Int { bits: 16 }, i16 => JitType::Int { bits: 16 },
    u32 => JitType::Int { bits: 32 }, i32 => JitType::Int { bits: 32 },
    u64 => JitType::Int { bits: 64 }, i64 => JitType::Int { bits: 64 },
    u128 => JitType::Int { bits: 128 }, i128 => JitType::Int { bits: 128 },
    f32 => JitType::Float { format: forge_ir::ir::types::FloatFmt::F32 }, f64 => JitType::Float { format: forge_ir::ir::types::FloatFmt::F64 },
    char => JitType::Int { bits: 32 },
    bool => JitType::Bool,
    () => JitType::Void,
}

unsafe impl JitValue for usize {
    fn jit_type(target: &TargetSpec) -> JitType {
        JitType::Int {
            bits: target.pointer_bits(),
        }
    }
}

unsafe impl JitValue for isize {
    fn jit_type(target: &TargetSpec) -> JitType {
        JitType::Int {
            bits: target.pointer_bits(),
        }
    }
}

macro_rules! pointer_values {
    ($($t:ty),* $(,)?) => {
        $(
            unsafe impl<T: 'static> JitValue for $t {
                fn jit_type(_target: &TargetSpec) -> JitType {
                    JitType::Ptr { addr_space: 0 }
                }
            }
        )*
    };
}

// Option<NonNull<T>> 有 Rust 保证的空指针表示；Option<*const/mut T> 还须
// 区分 None 与 Some(null)，没有单指针 ABI 保证，故不提供映射。
pointer_values!(*const T, *mut T, NonNull<T>, Option<NonNull<T>>);

macro_rules! fn_value {
    ($($p:ident),*) => {
        unsafe impl<$($p: JitValue,)* R: JitValue> JitValue for extern "C" fn($($p),*) -> R {
            fn jit_type(target: &TargetSpec) -> JitType {
                let mut rets = Vec::new();
                if !matches!(R::jit_type(target), JitType::Void) {
                    rets.push(R::jit_type(target));
                }
                JitType::Function {
                    params: vec![$($p::jit_type(target)),*],
                    rets,
                    variadic: false,
                }
            }
        }
    };
}

fn_value!();
fn_value!(A);
fn_value!(A, B);
fn_value!(A, B, C);
fn_value!(A, B, C, D);
fn_value!(A, B, C, D, E);
fn_value!(A, B, C, D, E, F);
fn_value!(A, B, C, D, E, F, G);
fn_value!(A, B, C, D, E, F, G, H);
fn_value!(A, B, C, D, E, F, G, H, I);
fn_value!(A, B, C, D, E, F, G, H, I, J);
fn_value!(A, B, C, D, E, F, G, H, I, J, K);
fn_value!(A, B, C, D, E, F, G, H, I, J, K, L);
fn_value!(A, B, C, D, E, F, G, H, I, J, K, L, M);
fn_value!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
fn_value!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);
fn_value!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P);

/// `bind` 使用的函数指针签名声明。
///
/// # Safety
/// Self 必须是平台 C 函数指针类型，`source` 须准确描述各参数与返回值。
/// 物理 ABI 由绑定层使用编译请求的布局、机器和规则统一规划，不能由实现者另猜。
/// 该约定不意味着生成代码可安全执行，也不意味着任意返回位模式都有效。
pub unsafe trait JitCallSignature: Copy + 'static {
    fn source(target: &TargetSpec) -> JitSigShape;
}

macro_rules! call_signature {
    ($($p:ident),*) => {
        unsafe impl<$($p: JitValue,)* R: JitValue> JitCallSignature for extern "C" fn($($p),*) -> R {
            fn source(target: &TargetSpec) -> JitSigShape {
                let mut returns = Vec::new();
                if !matches!(R::jit_type(target), JitType::Void) {
                    returns.push(R::jit_type(target));
                }
                JitSigShape {
                    params: vec![$($p::jit_type(target)),*],
                    returns,
                    variadic: false,
                }
            }

        }
    };
}

call_signature!();
call_signature!(A);
call_signature!(A, B);
call_signature!(A, B, C);
call_signature!(A, B, C, D);
call_signature!(A, B, C, D, E);
call_signature!(A, B, C, D, E, F);
call_signature!(A, B, C, D, E, F, G);
call_signature!(A, B, C, D, E, F, G, H);
call_signature!(A, B, C, D, E, F, G, H, I);
call_signature!(A, B, C, D, E, F, G, H, I, J);
call_signature!(A, B, C, D, E, F, G, H, I, J, K);
call_signature!(A, B, C, D, E, F, G, H, I, J, K, L);
call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M);
call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);
call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P);

// v32 M3：C 变参函数指针（Rust 1.99 稳定的 `...` 类型）。
// 固定前缀参与 source/ABI 校验；`...` 由调用者与 Rust 变参类型保证。

unsafe impl<R: JitValue> JitValue for unsafe extern "C" fn(...) -> R {
    fn jit_type(target: &TargetSpec) -> JitType {
        let mut rets = Vec::new();
        if !matches!(R::jit_type(target), JitType::Void) {
            rets.push(R::jit_type(target));
        }
        JitType::Function {
            params: Vec::new(),
            rets,
            variadic: true,
        }
    }
}

macro_rules! variadic_value {
    ($($p:ident),*) => {
        unsafe impl<$($p: JitValue,)* R: JitValue> JitValue
            for unsafe extern "C" fn($($p),*, ...) -> R
        {
            fn jit_type(target: &TargetSpec) -> JitType {
                let mut rets = Vec::new();
                if !matches!(R::jit_type(target), JitType::Void) {
                    rets.push(R::jit_type(target));
                }
                JitType::Function {
                    params: vec![$($p::jit_type(target)),*],
                    rets,
                    variadic: true,
                }
            }
        }
    };
}

variadic_value!(A);
variadic_value!(A, B);
variadic_value!(A, B, C);
variadic_value!(A, B, C, D);
variadic_value!(A, B, C, D, E);
variadic_value!(A, B, C, D, E, F);
variadic_value!(A, B, C, D, E, F, G);
variadic_value!(A, B, C, D, E, F, G, H);
variadic_value!(A, B, C, D, E, F, G, H, I);
variadic_value!(A, B, C, D, E, F, G, H, I, J);
variadic_value!(A, B, C, D, E, F, G, H, I, J, K);
variadic_value!(A, B, C, D, E, F, G, H, I, J, K, L);
variadic_value!(A, B, C, D, E, F, G, H, I, J, K, L, M);
variadic_value!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
variadic_value!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);

unsafe impl<R: JitValue> JitCallSignature for unsafe extern "C" fn(...) -> R {
    fn source(target: &TargetSpec) -> JitSigShape {
        let mut returns = Vec::new();
        if !matches!(R::jit_type(target), JitType::Void) {
            returns.push(R::jit_type(target));
        }
        JitSigShape {
            params: Vec::new(),
            returns,
            variadic: true,
        }
    }
}

macro_rules! variadic_call_signature {
    ($($p:ident),*) => {
        unsafe impl<$($p: JitValue,)* R: JitValue> JitCallSignature
            for unsafe extern "C" fn($($p),*, ...) -> R
        {
            fn source(target: &TargetSpec) -> JitSigShape {
                let mut returns = Vec::new();
                if !matches!(R::jit_type(target), JitType::Void) {
                    returns.push(R::jit_type(target));
                }
                JitSigShape {
                    params: vec![$($p::jit_type(target)),*],
                    returns,
                    variadic: true,
                }
            }

        }
    };
}

variadic_call_signature!(A);
variadic_call_signature!(A, B);
variadic_call_signature!(A, B, C);
variadic_call_signature!(A, B, C, D);
variadic_call_signature!(A, B, C, D, E);
variadic_call_signature!(A, B, C, D, E, F);
variadic_call_signature!(A, B, C, D, E, F, G);
variadic_call_signature!(A, B, C, D, E, F, G, H);
variadic_call_signature!(A, B, C, D, E, F, G, H, I);
variadic_call_signature!(A, B, C, D, E, F, G, H, I, J);
variadic_call_signature!(A, B, C, D, E, F, G, H, I, J, K);
variadic_call_signature!(A, B, C, D, E, F, G, H, I, J, K, L);
variadic_call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M);
variadic_call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
variadic_call_signature!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);

#[cfg(test)]
mod v32_tests {
    use super::*;

    fn t32() -> TargetSpec {
        let mut layout = forge_ir::DataLayout::default();
        layout.pointer_layout.insert(0, (4, 4));
        TargetSpec::new(
            "x86".into(),
            None,
            layout,
            vec![8, 16, 32],
            crate::TargetFeatures::new(),
        )
        .unwrap()
    }

    #[test]
    fn usize_follows_target_pointer_width_not_host_cfg() {
        assert_eq!(
            <usize as JitValue>::jit_type(&t32()),
            JitType::Int { bits: 32 }
        );
        assert_eq!(
            <isize as JitValue>::jit_type(&t32()),
            JitType::Int { bits: 32 }
        );
        assert_eq!(
            <*const u8 as JitValue>::jit_type(&t32()),
            JitType::Ptr { addr_space: 0 }
        );
    }

    #[test]
    fn function_pointer_has_a_real_function_type() {
        type Cb = extern "C" fn(i64) -> i64;
        assert_eq!(
            <Cb as JitValue>::jit_type(&t32()),
            JitType::Function {
                params: vec![JitType::Int { bits: 64 }],
                rets: vec![JitType::Int { bits: 64 }],
                variadic: false,
            }
        );
        assert_eq!(
            <Cb as JitValue>::jit_type(&t32()).to_abi(),
            JitType::Ptr { addr_space: 0 }
        );
    }

    #[test]
    fn wide_source_does_not_guess_registers_from_pointer_width() {
        let source = <extern "C" fn(i128) -> i128 as JitCallSignature>::source(&t32());
        assert_eq!(source.params, vec![JitType::Int { bits: 128 }]);
        assert_eq!(source.returns, source.params);
    }

    #[test]
    fn fieldless_enum_abi_is_its_repr() {
        use crate::pipeline::signature::JitEnumVariant;
        let e = JitType::Enum {
            repr: Box::new(JitType::Int { bits: 8 }),
            variants: vec![
                JitEnumVariant {
                    name: "A".into(),
                    discriminant: 0,
                    fields: Vec::new(),
                },
                JitEnumVariant {
                    name: "B".into(),
                    discriminant: 1,
                    fields: Vec::new(),
                },
            ],
        };
        assert_eq!(e.to_abi(), JitType::Int { bits: 8 });
    }

    #[test]
    fn data_enum_and_union_are_explicitly_unsupported_by_value() {
        use crate::pipeline::signature::JitEnumVariant;
        let data = JitType::Enum {
            repr: Box::new(JitType::Int { bits: 8 }),
            variants: vec![JitEnumVariant {
                name: "A".into(),
                discriminant: 0,
                fields: vec![JitType::Int { bits: 32 }],
            }],
        };
        assert!(matches!(data.to_abi(), JitType::UnsupportedAbi(_)));
        let union = JitType::Union {
            size: 8,
            align: 8,
            fields: vec![
                JitType::Int { bits: 64 },
                JitType::Float {
                    format: forge_ir::ir::types::FloatFmt::F64,
                },
            ],
        };
        assert!(matches!(union.to_abi(), JitType::UnsupportedAbi(_)));
    }
}
