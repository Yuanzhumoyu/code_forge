//! `jit_rust_abi` feature 的 Bevy `Reflect` 适配边界（v32 §7）。
//!
//! **重要事实**：Bevy `Reflect` 的 `TypeInfo` 只描述字段/变体的**逻辑形状**，不暴露
//! 字段偏移、字段大小或 `repr`；因此它**不能**单独生成可用的 C ABI 布局。这里先提供：
//!
//! - 标量的 `JitReflect` 投影；
//! - `bevy_jit_type::<T>()` 对聚合类型明确返回 `UnsupportedAbi`，不猜布局；
//! - 真正的 Rust ABI↔C 线格式仍需 M2 的 `#[derive(JitValue)]`/显式布局信息。
//!
//! 启用 `jit_rust_abi` 时才编译本模块；核心 `JitType`/`bind` 不依赖 Bevy。

use crate::pipeline::signature::JitType;
use bevy_reflect::{Reflect, TypeInfo, Typed};

/// Rust 类型的反射投影（Bevy `Reflect` 适配器实现点）。
///
/// 规范：只能返回**已知布局**的标量；聚合类型返回 `UnsupportedAbi`，绝不猜字段偏移。
/// 此接口反射当前进程的 Rust 类型，isize/usize 采用该类型自身位宽；
/// 客体目标的类型投影由带 TargetSpec 的 JitValue 接口处理。
pub trait JitReflect {
    fn jit_type() -> JitType;
}

macro_rules! scalar_impls {
    ($($ty:ty => $bits:expr),* $(,)?) => {
        $(
            impl JitReflect for $ty {
                fn jit_type() -> JitType {
                    JitType::Int { bits: $bits }
                }
            }
        )*
    };
}

scalar_impls!(
    i8 => 8, i16 => 16, i32 => 32, i64 => 64, i128 => 128,
    u8 => 8, u16 => 16, u32 => 32, u64 => 64, u128 => 128,
);

impl JitReflect for bool {
    fn jit_type() -> JitType {
        JitType::Bool
    }
}

impl JitReflect for char {
    fn jit_type() -> JitType {
        JitType::Int { bits: 32 }
    }
}

impl JitReflect for f32 {
    fn jit_type() -> JitType {
        JitType::Float {
            format: forge_ir::ir::types::FloatFmt::F32,
        }
    }
}

impl JitReflect for f64 {
    fn jit_type() -> JitType {
        JitType::Float {
            format: forge_ir::ir::types::FloatFmt::F64,
        }
    }
}

impl JitReflect for isize {
    fn jit_type() -> JitType {
        JitType::Int { bits: isize::BITS }
    }
}

impl JitReflect for usize {
    fn jit_type() -> JitType {
        JitType::Int { bits: usize::BITS }
    }
}

/// Bevy `Reflect` 类型 → `JitType`。聚合类型 fail-closed（Bevy 不提供字段布局）。
pub fn bevy_jit_type<T: Reflect + Typed + 'static>() -> JitType {
    let tid = std::any::TypeId::of::<T>();
    if tid == std::any::TypeId::of::<isize>() {
        return <isize as JitReflect>::jit_type();
    }
    if tid == std::any::TypeId::of::<usize>() {
        return <usize as JitReflect>::jit_type();
    }
    if tid == std::any::TypeId::of::<i8>() {
        return JitType::Int { bits: 8 };
    }
    if tid == std::any::TypeId::of::<i16>() {
        return JitType::Int { bits: 16 };
    }
    if tid == std::any::TypeId::of::<i32>() {
        return JitType::Int { bits: 32 };
    }
    if tid == std::any::TypeId::of::<i64>() {
        return JitType::Int { bits: 64 };
    }
    if tid == std::any::TypeId::of::<i128>() {
        return JitType::Int { bits: 128 };
    }
    if tid == std::any::TypeId::of::<u8>() {
        return JitType::Int { bits: 8 };
    }
    if tid == std::any::TypeId::of::<u16>() {
        return JitType::Int { bits: 16 };
    }
    if tid == std::any::TypeId::of::<u32>() {
        return JitType::Int { bits: 32 };
    }
    if tid == std::any::TypeId::of::<u64>() {
        return JitType::Int { bits: 64 };
    }
    if tid == std::any::TypeId::of::<u128>() {
        return JitType::Int { bits: 128 };
    }
    if tid == std::any::TypeId::of::<bool>() {
        return JitType::Bool;
    }
    if tid == std::any::TypeId::of::<char>() {
        return JitType::Int { bits: 32 };
    }
    if tid == std::any::TypeId::of::<f32>() {
        return JitType::Float {
            format: forge_ir::ir::types::FloatFmt::F32,
        };
    }
    if tid == std::any::TypeId::of::<f64>() {
        return JitType::Float {
            format: forge_ir::ir::types::FloatFmt::F64,
        };
    }
    match T::type_info() {
        TypeInfo::Struct(_) | TypeInfo::TupleStruct(_) => JitType::UnsupportedAbi(
            "bevy_reflect 不暴露字段偏移/大小；聚合需 M2 #[derive(JitValue)] 或 repr(C)".into(),
        ),
        TypeInfo::Enum(_) => JitType::UnsupportedAbi(
            "bevy_reflect EnumInfo 不暴露 repr/discriminant 布局；需显式 repr 或 M2".into(),
        ),
        _ => JitType::UnsupportedAbi("bevy_reflect 该形态没有可验证的 C ABI 布局".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_projection_is_exact() {
        assert_eq!(<i32 as JitReflect>::jit_type(), JitType::Int { bits: 32 });
        assert_eq!(<u128 as JitReflect>::jit_type(), JitType::Int { bits: 128 });
        assert_eq!(<bool as JitReflect>::jit_type(), JitType::Bool);
        assert_eq!(
            <f64 as JitReflect>::jit_type(),
            JitType::Float {
                format: forge_ir::ir::types::FloatFmt::F64
            }
        );
    }

    #[test]
    fn bevy_struct_is_explicitly_unsupported() {
        assert!(matches!(
            bevy_jit_type::<Vec<i32>>(),
            JitType::UnsupportedAbi(_)
        ));
    }

    #[test]
    fn pointer_sized_reflection_preserves_native_rust_layout() {
        for (projection, reflected, bytes) in [
            (
                <isize as JitReflect>::jit_type(),
                bevy_jit_type::<isize>(),
                std::mem::size_of::<isize>(),
            ),
            (
                <usize as JitReflect>::jit_type(),
                bevy_jit_type::<usize>(),
                std::mem::size_of::<usize>(),
            ),
        ] {
            assert_eq!(projection, reflected);
            let JitType::Int { bits } = reflected else {
                panic!("Rust 指针宽整数必须反射为整数");
            };
            assert_eq!(u64::from(bits), bytes as u64 * 8);
        }
    }
}
