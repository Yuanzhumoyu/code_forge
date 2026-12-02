#![no_std]

mod shared {
    pub const LABEL: &[u8; 26] = b"same-promoted-debug-object";
    // rustc 会在调用者 CGU 中保留可内联泛型副本；Forge 仍需为各副本独立生成代码和调试信息。
    #[inline]
    pub fn generic_copy<T: Copy>(value: T) -> T {
        value
    }
}

pub mod alpha {
    #[unsafe(no_mangle)]
    pub extern "C" fn alpha(value: u32) -> u32 {
        let label = crate::shared::LABEL;
        let _ = label;
        crate::shared::generic_copy(value.wrapping_add(11))
    }
}

pub mod beta {
    #[unsafe(no_mangle)]
    pub extern "C" fn beta(value: u32) -> u32 {
        let label = crate::shared::LABEL;
        let _ = label;
        crate::shared::generic_copy(value.wrapping_add(37))
    }
}
