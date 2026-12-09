//! 金标的独立 ABI 参照：实际返回寄存器、完整保存值和四个 Win64 home 槽。
use backend::{CompileOptions, CompileSession, CompiledFunction, TargetMachine};
use code_forge::{backend, ir};
use forge_test_model::{CaseResult, MatrixReport, Outcome};
#[cfg(all(target_arch = "x86_64", windows))]
use forge_tests::exec::executor::{Executor, NativeExecutor};
use ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};

#[path = "../../../backend/forge-codegen/tests/common/golden_cases.rs"]
mod golden_cases;
#[path = "common/llvm_caller.rs"]
mod llvm_caller;

fn function<M: TargetMachine>(machine: &M, code: Vec<u8>) -> CompiledFunction {
    CompiledFunction {
        target: forge_tests::exec::artifact::target(
            machine.isa_info().name(),
            ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            machine.int_widths(),
        ),
        alignment: machine.isa_info().code_alignment(),
        code_size: code.len(),
        code,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

#[test]
fn golden_guest_riscv_float_return_uses_fa0() {
    forge_test_model::report_test("golden_guest_riscv_float_return_uses_fa0", || {
        if let Err(reason) = llvm_caller::available() {
            return Outcome::Unavailable { reason };
        }
        let machine = backend::riscv64::TargetMachine::new();
        let conv = ir::CallConvId::Builtin(ir::ConvName::Lp64d);
        let code = golden_cases::code_for(machine.clone(), "f64_add", conv);
        let caller = llvm_caller::assemble(
            "riscv-float-return",
            "riscv64-unknown-none-elf",
            &format!(
                r#"
.text
.option norvc
.option norelax
.globl _start
_start:
addi sp,sp,-16
sd ra,8(sp)
li t0,0x3ff8000000000000
fmv.d.x fa0,t0
li t0,0x4002000000000000
fmv.d.x fa1,t0
jal ra,golden
fmv.x.d a0,fa0
ld ra,8(sp)
addi sp,sp,16
ret
golden:
.byte {}
"#,
                llvm_caller::bytes(&code)
            ),
        );
        caller.assert_callee("golden", &code);
        let result = forge_tests::exec::qemu::exec_riscv64_code(
            &[(0, function(&machine, caller.code))],
            0,
            &[],
        )
        .unwrap();
        assert_eq!(result, 3.75f64.to_bits());
        Outcome::Executed
    });
}

#[cfg(all(target_arch = "x86_64", windows))]
#[test]
fn golden_x86_preserves_both_halves_of_xmm15() {
    forge_test_model::report_test("golden_x86_preserves_both_halves_of_xmm15", || {
        if let Err(reason) = llvm_caller::available() {
            return Outcome::Unavailable { reason };
        }
        let machine = backend::x86::TargetMachine::new();
        // 金标核对 XMM6–15（Win64 callee-saved）逐位保留：被测体必须按 Win64
        // 生成。SysV 下 XMM8–15 是 caller-saved，用它写不出这条断言。
        let conv = ir::CallConvId::Builtin(ir::ConvName::Win64);
        let code = golden_cases::code_for(machine.clone(), "f64_add", conv);
        let caller = llvm_caller::assemble(
            "x86-xmm",
            "x86_64-unknown-linux-gnu",
            &format!(
                r#"
.text
.globl _start
_start:
subq $56,%rsp
movdqu %xmm15,32(%rsp)
movdqu sentinel(%rip),%xmm15
movsd first(%rip),%xmm0
movsd second(%rip),%xmm1
callq golden
movq %xmm15,%rax
psrldq $8,%xmm15
movq %xmm15,%rdx
movabsq $0x1122334455667788,%rcx
xorq %rcx,%rax
movabsq $0x8899aabbccddeeff,%rcx
xorq %rcx,%rdx
orq %rdx,%rax
sete %al
movzbl %al,%eax
movdqu 32(%rsp),%xmm15
addq $56,%rsp
retq
golden:
.byte {}
.balign 8
sentinel:
.quad 0x1122334455667788,0x8899aabbccddeeff
first:
.quad 0x3ff8000000000000
second:
.quad 0x4002000000000000
"#,
                llvm_caller::bytes(&code)
            ),
        );
        caller.assert_callee("golden", &code);
        assert_eq!(
            NativeExecutor
                .exec_code(&function(&machine, caller.code), &[])
                .unwrap(),
            1
        );
        Outcome::Executed
    });
}

#[cfg(all(target_arch = "x86_64", windows))]
#[test]
fn golden_x86_call_reserves_all_four_home_slots() {
    forge_test_model::report_test("golden_x86_call_reserves_all_four_home_slots", || {
        if let Err(reason) = llvm_caller::available() {
            return Outcome::Unavailable { reason };
        }
        let machine = backend::x86::TargetMachine::new();
        // 本用例核对 Win64 的四个 home 槽 ⇒ 必须用 win64 约定生成。
        let conv = ir::CallConvId::Builtin(ir::ConvName::Win64);
        let module = golden_cases::build_call_module(conv);
        let compiled = CompileSession::for_module(machine.clone(), &module)
            .unwrap()
            .compile_module(&module)
            .unwrap();
        let callee = compiled.function("caller").unwrap();
        assert_eq!(callee.relocations.len(), 1);
        let offset = callee.relocations[0].offset;
        assert_eq!(callee.code[offset - 1], 0xe8);
        let caller = llvm_caller::assemble(
            "x86-home",
            "x86_64-unknown-linux-gnu",
            &format!(
                r#"
.text
.globl _start
_start:
pushq %r15
subq $32,%rsp
movabsq $0x1122334455667788,%r15
callq golden
movabsq $0x1122334455667788,%rdx
cmpq %rdx,%r15
sete %al
movzbl %al,%eax
addq $32,%rsp
popq %r15
retq
golden:
.byte {}
.long independent_home_user - . - 4
.byte {}
independent_home_user:
movabsq $0x9988776655443322,%rdx
movq %rdx,8(%rsp)
movq %rdx,16(%rsp)
movq %rdx,24(%rsp)
movq %rdx,32(%rsp)
leaq 1(%rcx),%rax
retq
"#,
                llvm_caller::bytes(&callee.code[..offset]),
                llvm_caller::bytes(&callee.code[offset + 4..])
            ),
        );
        let start = caller.symbols["golden"];
        assert_eq!(&caller.code[start..start + offset], &callee.code[..offset]);
        assert_eq!(
            &caller.code[start + offset + 4..start + callee.code.len()],
            &callee.code[offset + 4..]
        );
        assert_eq!(
            NativeExecutor
                .exec_code(&function(&machine, caller.code), &[])
                .unwrap(),
            1
        );
        Outcome::Executed
    });
}

#[test]
fn golden_guest_riscv_preserves_every_fs_register() {
    let registers = [8, 9, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];
    let cases = [
            ("off", CompileOptions::off()),
            (
                "o2",
                CompileOptions::speed(code_forge::prelude::OptimizationLevel::O2),
            ),
        ]
        .into_iter()
        .map(|(tag, options)| CaseResult::observe(tag, || {
            if let Err(reason) = llvm_caller::available() {
                return Outcome::Unavailable { reason };
            }
            let machine = backend::riscv64::TargetMachine::new();
            let mut builder = FunctionBuilder::new(
                "destroy_fs",
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::I64]),
            );
            builder.create_block_here();
            // Deliberately overwrite all ABI-saved physical floats inside the compiled frame.
            for register in registers {
                builder.inline_asm(&format!("fmv.d.x f{register}, x0"));
            }
            let value = builder.constant(7i64);
            builder.ret(&[value]);
            let artifact = CompileSession::new(machine.clone())
                .with_options(options)
                .compile(&builder.finish().unwrap())
                .unwrap();
            let saved = artifact
                .signature
                .entry_plan
                .callee_saved
                .regs
                .iter()
                .filter(|reg| reg.class.is_fp())
                .collect::<Vec<_>>();
            assert_eq!(
                saved.iter().map(|reg| reg.slot).collect::<Vec<_>>(),
                registers
            );
            assert!(saved.iter().all(|reg| reg.class.bits() == 64));
            let mut assembly = String::from(
                ".text\n.option norvc\n.option norelax\n.globl _start\n_start:\naddi sp,sp,-16\nsd ra,8(sp)\n",
            );
            for (index, register) in registers.iter().enumerate() {
                assembly.push_str(&format!(
                    "li t0,{}\nfmv.d.x f{register},t0\n",
                    0x1122_3344_0000_0000u64 + index as u64
                ));
            }
            assembly.push_str("jal ra,golden\nli t2,0\n");
            for (index, register) in registers.iter().enumerate() {
                assembly.push_str(&format!(
                    "fmv.x.d t1,f{register}\nli t0,{}\nxor t1,t1,t0\nor t2,t2,t1\n",
                    0x1122_3344_0000_0000u64 + index as u64
                ));
            }
            assembly.push_str(&format!(
                "seqz a0,t2\nld ra,8(sp)\naddi sp,sp,16\nret\ngolden:\n.byte {}\n",
                llvm_caller::bytes(&artifact.function.code)
            ));
            let caller = llvm_caller::assemble(
                &format!("riscv-fs-{tag}"),
                "riscv64-unknown-none-elf",
                &assembly,
            );
            caller.assert_callee("golden", &artifact.function.code);
            assert_eq!(
                forge_tests::exec::qemu::exec_riscv64_code(
                    &[(0, function(&machine, caller.code))],
                    0,
                    &[]
                )
                .unwrap(),
                1,
                "{tag}"
            );
            Outcome::Executed
        }))
        .collect();
    let report =
        MatrixReport::new("golden_guest_riscv_preserves_every_fs_register", cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 2, "{report:?}");
    assert_eq!(report.counts().failed, 0, "{report:?}");
}
