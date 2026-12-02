//! 未声明计算能力的手写／生成后端可以汇编，但编译不能默认取得 64 位能力。
use std::sync::Arc;

use forge_codegen::machine::{
    abi::TargetABI, encoder::TargetEncoder, frame::TargetFrameLowering, isa_info::IsaInfo,
    lowering::TargetLowering, reg_info::TargetRegInfo,
};
use forge_codegen::{CompileOptions, CompileSession, TargetMachine};
use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext};
use forge_opt::OptimizationLevel;

include!("isa/declarations/integer_capabilities.rs");

type X86 = forge_codegen::x86::TargetMachine;
struct Undeclared(X86);
struct Declared {
    base: Undeclared,
    widths: &'static [u16],
}

impl TargetMachine for Declared {
    type Inst = <X86 as TargetMachine>::Inst;
    type Reg = <X86 as TargetMachine>::Reg;
    fn isa_info(&self) -> &Arc<dyn IsaInfo> {
        self.base.isa_info()
    }
    fn reg_info(&self) -> &Arc<dyn TargetRegInfo<Reg = Self::Reg>> {
        self.base.reg_info()
    }
    fn abi(&self) -> &Arc<dyn TargetABI<Reg = Self::Reg>> {
        self.base.abi()
    }
    fn lowering(&self) -> &Arc<dyn TargetLowering<Inst = Self::Inst>> {
        self.base.lowering()
    }
    fn encoder(&self) -> &Arc<dyn TargetEncoder<Inst = Self::Inst>> {
        self.base.encoder()
    }
    fn frame_lowering(&self) -> &Arc<dyn TargetFrameLowering<Inst = Self::Inst>> {
        self.base.frame_lowering()
    }
    fn int_widths(&self) -> &[u16] {
        self.widths
    }
}

// 故意不实现 int_widths，覆盖公共 trait 的默认值，而不是测试自己的空列表。
impl TargetMachine for Undeclared {
    type Inst = <X86 as TargetMachine>::Inst;
    type Reg = <X86 as TargetMachine>::Reg;
    fn isa_info(&self) -> &Arc<dyn IsaInfo> {
        self.0.isa_info()
    }
    fn reg_info(&self) -> &Arc<dyn TargetRegInfo<Reg = Self::Reg>> {
        self.0.reg_info()
    }
    fn abi(&self) -> &Arc<dyn TargetABI<Reg = Self::Reg>> {
        self.0.abi()
    }
    fn lowering(&self) -> &Arc<dyn TargetLowering<Inst = Self::Inst>> {
        panic!("missing capabilities must be rejected before instruction selection")
    }
    fn encoder(&self) -> &Arc<dyn TargetEncoder<Inst = Self::Inst>> {
        self.0.encoder()
    }
    fn frame_lowering(&self) -> &Arc<dyn TargetFrameLowering<Inst = Self::Inst>> {
        self.0.frame_lowering()
    }
}

fn reject<M: TargetMachine>(machine: M) {
    let mut builder = FunctionBuilder::new(
        "empty",
        TypeContext::new(),
        FunctionSignature::new(&[], &[]),
    );
    builder.create_block_here();
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    let machine = Arc::new(machine);
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::from_arc(machine.clone()).with_options(options);
        let error = session
            .compile(&function)
            .expect_err("missing integer declaration");
        assert!(
            error.to_string().contains("invalid integer capabilities"),
            "{error}"
        );
        let error = session
            .compile_module(&forge_ir::Module::new())
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("invalid integer capabilities"),
            "{error}"
        );
    }
}

#[test]
fn missing_trait_declaration_cannot_reach_lowering() {
    reject(Undeclared(X86::new()));
}

#[test]
fn invalid_declarations_cannot_reach_lowering() {
    for widths in [&[0, 8][..], &[32, 16], &[8, 8], &[24], &[128]] {
        reject(Declared {
            base: Undeclared(X86::new()),
            widths,
        });
    }
}

#[test]
fn generated_assembly_only_target_cannot_compile_ir() {
    let machine = toy16::TargetMachine::new();
    assert!(machine.int_widths().is_empty());
    assert!(machine.assembler().is_some());
    reject(machine);
}

#[test]
fn generated_narrow_targets_keep_explicit_computation_widths() {
    // 三份谱都用 32 位指令字；不能从编码字长推断计算宽度。
    assert_eq!(frame_addr8::TargetMachine::new().int_widths(), &[8]);
    assert_eq!(frame_addr16::TargetMachine::new().int_widths(), &[16]);
    assert_eq!(frame_addr32::TargetMachine::new().int_widths(), &[32]);
}
