//! 外部标签使用 Block 身份；覆盖窄寄存器、scaled 分支、同目标不同参数。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;
use forge_isa_runtime::machine::{assembler::TargetAssembler, inst::MachineInst};

include!("isa/declarations/asm_branch.rs");

fn labels<A: TargetAssembler>(asm: A, text: &str) {
    // 超过窄目标的地址范围也合法：这是实体 ID，布局时才换成实际位移。
    for id in [1, 3, 257, 65537] {
        let target = Block::new(id);
        let insts = asm
            .parse_insts_with_labels(text, &[("exit", target)])
            .unwrap();
        assert_eq!(insts.len(), 1);
        assert_eq!(insts[0].branch_targets().as_slice(), &[target]);
    }
}

#[test]
fn external_labels_keep_identity_across_register_and_instruction_widths() {
    labels(demo8::Assembler, "brz A0, exit");
    labels(demo16::Assembler, "brz A0, exit");
    labels(demo_inst8::Assembler, "brz A0, exit");
    labels(label32::Assembler, "b exit");
    // 数字源位移仍按 unit 编码，与外部 Block 的不缩放契约分开。
    assert_eq!(
        label32::encode(&label32::assemble("b 6").unwrap()).unwrap(),
        [1, 3]
    );
    labels(forge_codegen::x86::Assembler, "jmp exit");
    labels(forge_codegen::arm64::Assembler, "b exit");
    labels(forge_codegen::riscv64::Assembler, "beq x10, x0, exit");
    let asm = forge_codegen::arm64::Assembler;
    assert!(
        asm.parse_insts_with_labels("exit: b exit", &[("exit", Block::new(1))])
            .is_err()
    );
    assert!(
        asm.parse_insts_with_labels(
            "b exit",
            &[("exit", Block::new(1)), ("exit", Block::new(2))]
        )
        .is_err()
    );
}

fn branch(conv: ConvName, text: &str, wide: bool) -> Function {
    let ty = if wide { TypeId::I128 } else { TypeId::I64 };
    let mut b = FunctionBuilder::new(
        "asm_edges",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I64, "cond")], &[TypeId::I64])
            .with_calling_convention(CallConvId::builtin(conv)),
    );
    let (entry, p) = b.create_entry_block();
    let (done, q) = b.create_block_with_tys(&[ty]);
    b.switch_to_block(entry);
    let a = b.const_int(if wide { (11i128 << 64) | 41 } else { 41 }, ty);
    let c = b.const_int(if wide { (29i128 << 64) | 17 } else { 17 }, ty);
    b.asm_br("i,g", text, &p, Some((done, &[a])), &[("exit", done, &[c])]);
    b.switch_to_block(done);
    let result = if wide {
        let amount = b.const_int(64, ty);
        let high = b.ushr(q[0], amount);
        b.ireduce(high, TypeId::I64)
    } else {
        q[0]
    };
    b.ret(&[result]);
    b.finish().unwrap()
}

#[test]
fn asm_edges_compile_on_all_shipping_targets() {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        for wide in [false, true] {
            CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options.clone())
                .compile(&branch(ConvName::Win64, "cmp {0}, 0\njcc e, exit", wide))
                .unwrap();
            CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                .with_options(options.clone())
                .compile(&branch(ConvName::Aapcs64, "cbz {0}, exit", wide))
                .unwrap();
            CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                .with_options(options.clone())
                .compile(&branch(ConvName::Lp64d, "beq {0}, x0, exit", wide))
                .unwrap();
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn both_exits_execute_with_distinct_narrow_and_wide_arguments() {
    use forge_isa_runtime::ExecutableMemory;
    for options in [CompileOptions::off(), CompileOptions::default()] {
        for wide in [false, true] {
            let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options.clone())
                .compile(&branch(ConvName::Win64, "cmp {0}, 0\njcc e, exit", wide))
                .unwrap();
            let memory = ExecutableMemory::new(&code.function.code).unwrap();
            // SAFETY: 上述 IR 的入口／返回均为 Win64 i64；内存覆盖整个调用期。
            let call = unsafe { memory.get_fn::<unsafe extern "win64" fn(i64) -> i64>(0) }.unwrap();
            assert_eq!(unsafe { call(0) }, if wide { 29 } else { 17 });
            assert_eq!(unsafe { call(7) }, if wide { 11 } else { 41 });
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn output_captures_execute_on_normal_and_label_exits() {
    use forge_isa_runtime::ExecutableMemory;
    // 仅本测试使用的 IR 构造器与执行入口共用编译条件，关闭 JIT 时不留下死代码。
    fn output_branch(conv: ConvName, text: &str, constraints: &str) -> Function {
        let mut b = FunctionBuilder::new(
            "asm_output_edges",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "cond")], &[TypeId::I64])
                .with_calling_convention(CallConvId::builtin(conv)),
        );
        let (entry, p) = b.create_entry_block();
        let normal = b.create_block();
        let label = b.create_block();
        b.switch_to_block(entry);
        b.asm_br(
            constraints,
            text,
            &p,
            Some((normal, &[])),
            &[("exit", label, &[])],
        );
        for (block, tag) in [(normal, 100i64), (label, 200)] {
            b.switch_to_block(block);
            let a = b.asm_result(0, TypeId::I16);
            let c = b.asm_result(1, TypeId::I32);
            let a = b.uextend(a, TypeId::I64);
            let c = b.uextend(c, TypeId::I64);
            let sum = b.iadd(a, c);
            let tag = b.constant(tag);
            let sum = b.iadd(sum, tag);
            let sum = b.iadd(sum, p[0]);
            b.ret(&[sum]);
        }
        b.finish().unwrap()
    }
    for options in [CompileOptions::off(), CompileOptions::default()] {
        // r10 属于目标 scratch 池，显式输出也必须与溢出搬运协调。
        for constraints in [
            "i,g;o,g;o,g",
            "i,g;o,rax;o,r10",
            "i,rcx;o,rax;o,r10;c,rbx;c,rdx;c,rsi;c,rdi;c,r8;c,r9;c,r11;c,r12;c,r13;c,r14;c,r15",
        ] {
            let f = output_branch(
                ConvName::Win64,
                "mov {1}, 65535\nmov {2}, 41\ncmp {0}, 0\njcc e, exit\nadd {1}, 3",
                constraints,
            );
            let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options.clone())
                .compile(&f)
                .unwrap();
            let memory = ExecutableMemory::new(&code.function.code).unwrap();
            // SAFETY: IR 明确声明 Win64 i64 -> i64，映射内存在调用完成后才释放。
            let call = unsafe { memory.get_fn::<unsafe extern "win64" fn(i64) -> i64>(0) }.unwrap();
            assert_eq!(unsafe { call(0) }, 65535 + 41 + 200, "{constraints}");
            assert_eq!(unsafe { call(7) }, 2 + 41 + 100 + 7, "{constraints}");
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn counted_loop_outputs_survive_iteration_cloning() {
    use forge_isa_runtime::ExecutableMemory;
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let mut b = FunctionBuilder::new(
            "counted_asm_output",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "exit_at")], &[TypeId::I64])
                .with_calling_convention(CallConvId::builtin(ConvName::Win64)),
        );
        let (entry, p) = b.create_entry_block();
        let (head, state) = b.create_block_with_tys(&[TypeId::I64, TypeId::I64]);
        let body = b.create_block();
        let normal = b.create_block();
        let label = b.create_block();
        let (done, result) = b.create_block_with_tys(&[TypeId::I64]);
        b.switch_to_block(entry);
        let zero = b.constant(0i64);
        let one = b.constant(1i64);
        let bound = b.constant(3i64);
        b.jump(head, &[zero, zero]);
        b.switch_to_block(head);
        let more = b.icmp(IntCC::Slt, state[0], bound);
        b.branch(more, body, &[], done, &[state[1]]);
        b.switch_to_block(body);
        b.asm_br(
            "io,g;i,g;i,g",
            "add {0}, 7\ncmp {1}, {2}\njcc e, exit",
            &[state[1], state[0], p[0]],
            Some((normal, &[])),
            &[("exit", label, &[])],
        );
        b.switch_to_block(normal);
        let sum = b.asm_result(0, TypeId::I64);
        let next = b.iadd(state[0], one);
        b.jump(head, &[next, sum]);
        b.switch_to_block(label);
        let sum = b.asm_result(0, TypeId::I64);
        b.jump(done, &[sum]);
        b.switch_to_block(done);
        b.ret(&result);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: IR 签名与本机 Win64 调用匹配，内存覆盖调用期。
        let call = unsafe { memory.get_fn::<unsafe extern "win64" fn(i64) -> i64>(0) }.unwrap();
        for (exit, expected) in [(0, 7), (1, 14), (2, 21), (9, 21)] {
            assert_eq!(unsafe { call(exit) }, expected);
        }
    }
}
