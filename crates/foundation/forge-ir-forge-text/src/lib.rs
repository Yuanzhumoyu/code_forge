//! Forge 人体工学文本打印器（从 forge-ir 迁出；解析器在 `forge-ir-forge`）。
//!
//! 唯一对外入口是 [`ForgePrint`]（`forge_ir::text::Print<T>` 的实现）。

mod attrs;
mod common;
mod consts;
mod function;
mod module;
mod names;
mod prelude;

use forge_ir::text::{Print, PrintCtx, TextError};
use std::io;

/// Forge 人体工学文本打印器。
pub struct ForgePrint;

impl Print<forge_ir::Module> for ForgePrint {
    type Error = TextError;

    fn write<W: io::Write>(
        &self,
        module: &forge_ir::Module,
        _ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = module::render_module(module);
        out.write_all(text.as_bytes())?;
        Ok(())
    }
}

impl Print<forge_ir::Function> for ForgePrint {
    type Error = TextError;

    fn write<W: io::Write>(
        &self,
        func: &forge_ir::Function,
        _ctx: PrintCtx<'_>,
        out: &mut W,
    ) -> Result<(), Self::Error> {
        let text = function::render_function(func);
        out.write_all(text.as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::text::{Print, PrintCtx};
    use forge_ir::*;

    fn print_module(module: &Module) -> String {
        let mut buf = Vec::new();
        ForgePrint
            .write(module, PrintCtx::default(), &mut buf)
            .expect("forge text print");
        String::from_utf8(buf).expect("utf8")
    }

    /// 验证 `Invoke`、`Resume` 与 `AsmBr` 终结符均输出结构化文本，不再残留 `# TODO`。
    #[test]
    fn prints_invoke_resume_and_asm_br_terminators_without_todo() {
        let mut module = Module::new();
        let callee = module.declare_function(
            "callee",
            FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]),
        );
        let sig = FunctionSignature::new(&[(TypeId::I32, "a")], &[TypeId::I32]);
        module
            .define_function("caller_invoke", sig, |fb, params| {
                let entry = fb.current_block();
                let (normal, normal_params) = fb.create_block_with_tys(&[TypeId::I32]);
                let unwind = fb.create_block();
                fb.switch_to_block(entry);
                fb.invoke(callee, &[params[0]], TypeId::I32, normal, &[], unwind, &[]);
                fb.switch_to_block(normal);
                fb.ret(&[normal_params[0]]);
                fb.switch_to_block(unwind);
                fb.resume(params[0]);
            })
            .expect("define caller_invoke");

        let asm_sig = FunctionSignature::new(&[(TypeId::I64, "v")], &[TypeId::I64]);
        module
            .define_function("caller_asm_br", asm_sig, |fb, params| {
                let fall = fb.create_block();
                let alt = fb.create_block();
                fb.asm_br(
                    "in(reg)",
                    "jmp {alt}",
                    &[params[0]],
                    Some((fall, &[])),
                    &[("alt", alt, &[])],
                );
                fb.switch_to_block(fall);
                fb.ret(&[params[0]]);
                fb.switch_to_block(alt);
                let zero = fb.constant(0i64);
                fb.ret(&[zero]);
            })
            .expect("define caller_asm_br");

        let text = print_module(&module);
        assert!(!text.contains("# TODO"), "不应残留 TODO 占位符:\n{text}");
        assert!(
            text.contains("invoke @callee("),
            "缺少 invoke 打印:\n{text}"
        );
        assert!(text.contains("unwind "), "缺少 invoke unwind 分支:\n{text}");
        assert!(text.contains("resume %a"), "缺少 resume 值打印:\n{text}");
        assert!(
            text.contains("asm_br \"jmp {alt}\""),
            "缺少 asm_br 打印:\n{text}"
        );
        assert!(
            text.contains("fallthrough => "),
            "缺少 asm_br fallthrough 边:\n{text}"
        );
        assert!(
            text.contains("\"alt\" => "),
            "缺少 asm_br 命名标签边:\n{text}"
        );
    }
}
