//! 窄寄存器机器真实编译：载体来自目标，不能生成 GPR64 搬移。
mod common;
use forge_codegen::{CompileOptions, CompileSession, TargetMachine};
use forge_ir::*;

fn check<M: TargetMachine>(machine: impl Fn() -> M, width: u32) {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let types = TypeContext::new();
        let ty = types.int_ty(width);
        let mut b = FunctionBuilder::new(
            "asm_native_width",
            types,
            FunctionSignature::new(&[(ty, "x")], &[ty]),
        );
        let mut layout = DataLayout::default();
        layout.pointer_layout.insert(0, (width / 8, width / 8));
        b.set_data_layout(layout);
        let (_, p) = b.create_entry_block();
        let output =
            b.inline_asm_with("io,g;o,g", "mov {1}, {0}\nadd {0}, {0}, {1}", &p, &[ty, ty]);
        let sum = b.iadd(output[0], output[1]);
        b.ret(&[sum]);
        let code = CompileSession::new(machine())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        assert!(!code.function.code.is_empty());
        assert_eq!(code.function.code.len() % 4, 0);
    }
}

#[test]
fn eight_and_sixteen_bit_multi_output_asm_compile() {
    common::ensure_demo_conventions();
    check(common::demo8::TargetMachine::new, 8);
    check(common::demo16::TargetMachine::new, 16);
}
