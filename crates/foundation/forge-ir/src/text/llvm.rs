//! LLVM 方言的**显式打印入口**（S1.1 P0.5）。
//!
//! 本轮只收敛入口，不搬实现：实现仍在 [`crate::text::display`]，`Display`
//! 暂时继续输出 LLVM 文本。S1.1b 引入 Forge 方言后，`Display` 会切到 Forge，
//! 那时需要严格 LLVM 文本的调用方（clang/llc 验证、语料工具）统一改走
//! `text::llvm::print`。

/// 严格 LLVM 文本的打印函数。
pub mod print {
    use crate::ir::function::{Function, Module};

    /// 单个函数 → LLVM 文本（与 [`crate::text::display::function_to_string`] 同一实现）。
    pub use crate::text::display::function_to_string;

    /// 整个模块 → LLVM 文本（与 `Display for Module` 同一实现）。
    pub fn module_to_string(module: &Module) -> String {
        module.to_string()
    }

    /// 兼容别名：函数打印。
    #[inline]
    pub fn function(func: &Function) -> String {
        function_to_string(func)
    }
}

#[cfg(test)]
mod tests {
    use super::print;

    #[test]
    fn explicit_entry_matches_display() {
        let module = crate::text::parse_module("define i32 @f() { entry: ret i32 42 }").unwrap();
        assert_eq!(print::module_to_string(&module), module.to_string());
        let func = module.iter_functions().next().unwrap();
        assert_eq!(
            print::function(&func),
            crate::text::display::function_to_string(&func)
        );
    }
}
