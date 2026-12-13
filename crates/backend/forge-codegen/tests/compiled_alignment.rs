//! 相同后端走单函数／整模块／序列化入口，不能只在模块包装层补齐对齐。
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetMachine};
use std::sync::Arc;
#[path = "common/host_machine.rs"]
mod host_machine;

#[test]
fn every_compile_path_carries_the_backends_entry_alignment() {
    let mut ir = forge_ir_llvm::parse_module("define i64 @answer() { entry: ret i64 42 }").unwrap();
    ir.get_function_mut(forge_ir::FuncRef::new(0))
        .calling_convention = forge_ir::CallConvId::named(host_machine::CONVENTION);
    for alignment in [0, 1, 4, 13, 256] {
        let machine = if alignment == 1 {
            host_machine::ExternalMachine::new()
        } else {
            host_machine::ExternalMachine::with_code_alignment(alignment)
        };
        let frame_align = machine.frame_lowering().function_alignment();
        let context = Arc::new(
            CompileContext::new(Arc::new(machine), CompileOptions::off())
                .with_abi_registry(Arc::new(host_machine::abi_registry())),
        );
        let session = CompileSession::from_context(context);
        let direct = session.compile(ir.get_function(forge_ir::FuncRef::new(0)));
        let module = session.compile_module(&ir);
        if alignment == 0 {
            assert!(direct.unwrap_err().to_string().contains("alignment"));
            assert!(module.err().unwrap().to_string().contains("alignment"));
            continue;
        }
        let direct = direct.unwrap();
        let module = module.unwrap();
        let grouped = module.function("answer").unwrap();
        // 产物对齐 = lcm(ISA 指令地址步长, frame lowering 的函数入口对齐)
        let (mut a, mut b) = (alignment, frame_align);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let expected = alignment / a * frame_align;
        assert_eq!(direct.function.alignment, expected);
        assert_eq!(grouped.alignment, expected);
        assert_eq!(direct.function.code, grouped.code);
        assert_eq!(&direct.signature, module.signature("answer").unwrap());
        let complete = direct;
        let bytes = forge_codegen::plugin_abi::encode_compiled(&complete).unwrap();
        let decoded = forge_codegen::plugin_abi::decode_compiled(&bytes).unwrap();
        assert_eq!(decoded.function.alignment, expected);
        assert_eq!(decoded.signature, complete.signature);
    }
}
