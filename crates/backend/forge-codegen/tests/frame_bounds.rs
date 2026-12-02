//! 从公开编译入口验证帧错误，关闭 verifier 时也不得交付回绕的机器地址。
use forge_codegen::{CompileOptions, CompileSession, VerifyLevel};
use forge_ir::*;

fn excessive_frame(conv: ConvName, mode: u8) -> Function {
    let mut b = FunctionBuilder::new(
        "excessive_frame",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::PTR])
            .with_calling_convention(CallConvId::builtin(conv)),
    );
    let (block, _) = b.create_entry_block();
    let ptr = if mode == 0 {
        b.stack_addr(0)
    } else {
        b.alloca(TypeId::I64, 1)
    };
    b.ret(&[ptr]);
    let mut f = b.finish().unwrap();
    let ValueDef::Inst(id, _) = f.dfg.value_data(ptr).def else {
        unreachable!()
    };
    match mode {
        0 => f.dfg.inst_mut(id).immediates[0] = Immediate::Int(i64::MIN),
        1 => f.dfg.inst_mut(id).immediates[1] = Immediate::Uint(u64::MAX),
        2 => {
            // 本地对象单独可表示，叠加保存区和传出区后不可表示。
            f.dfg.inst_mut(id).immediates = smallvec::smallvec![
                Immediate::Type(TypeId::I8),
                Immediate::Uint(i32::MAX as u64 - 4096),
                Immediate::Uint(1),
                Immediate::Uint(0)
            ];
            f.make_inst(
                Opcode::OutgoingArgAddr,
                block,
                smallvec::smallvec![],
                smallvec::smallvec![Immediate::Uint(8192)],
                &[TypeId::PTR],
                InstFlags::NONE,
            );
        }
        3 => {
            f.dfg.inst_mut(id).immediates.clear();
        }
        _ => {}
    }
    f
}

#[test]
fn overflowing_and_malformed_frames_are_errors_on_all_backends() {
    for conv in [ConvName::Win64, ConvName::Aapcs64, ConvName::Lp64d] {
        for mode in 0..4 {
            let f = excessive_frame(conv, mode);
            let options = CompileOptions::off().with_verify(VerifyLevel::Off);
            let result = match conv {
                ConvName::Win64 => CompileSession::new(forge_codegen::x86::TargetMachine::new())
                    .with_options(options)
                    .compile(&f),
                ConvName::Aapcs64 => {
                    CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                        .with_options(options)
                        .compile(&f)
                }
                ConvName::Lp64d => {
                    CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                        .with_options(options)
                        .compile(&f)
                }
                _ => unreachable!(),
            };
            let error = result.expect_err("cannot emit an invalid frame");
            if mode == 2 {
                assert_eq!(
                    error.stage(),
                    forge_codegen::Stage::Frame,
                    "{conv:?}: {error}"
                );
            }
            let error = error.to_string();
            assert!(
                error.contains("invalid stack frame"),
                "{conv:?}/{mode}: {error}"
            );
        }
    }
}
