//! 同目标不同边、重复参数和交换循环不能通过寄存器别名实现。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::{
    CallConvId, ConvName, Function, FunctionBuilder, FunctionSignature, IntCC, TypeContext, TypeId,
};

fn branch_same_target(conv: ConvName, ty: TypeId) -> Function {
    let mut b = FunctionBuilder::new(
        "edge_values",
        TypeContext::new(),
        FunctionSignature::new(
            &[(ty, "a"), (ty, "b"), (TypeId::I64, "cond")],
            &[TypeId::I64],
        )
        .with_calling_convention(CallConvId::builtin(conv)),
    );
    let (entry, p) = b.create_entry_block();
    let (merge, q) = b.create_block_with_tys(&[ty, ty]);
    b.switch_to_block(entry);
    let zero = b.const_int(0, TypeId::I64);
    let yes = b.icmp(IntCC::Ne, p[2], zero);
    b.branch(yes, merge, &[p[0], p[1]], merge, &[p[1], p[0]]);
    b.switch_to_block(merge);
    // 参数搬运保持原宽度；算术使用各发行目标共有的宽度，单独验证窄参数的传递。
    let a = if ty == TypeId::I64 {
        q[0]
    } else {
        b.uextend(q[0], TypeId::I64)
    };
    let c = if ty == TypeId::I64 {
        q[1]
    } else {
        b.uextend(q[1], TypeId::I64)
    };
    let result = b.isub(a, c);
    b.ret(&[result]);
    b.finish().unwrap()
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
fn swap_loop(conv: ConvName) -> Function {
    let ty = TypeId::I64;
    let mut b = FunctionBuilder::new(
        "edge_swap",
        TypeContext::new(),
        FunctionSignature::new(&[(ty, "n")], &[ty])
            .with_calling_convention(CallConvId::builtin(conv)),
    );
    let (entry, p) = b.create_entry_block();
    let (head, q) = b.create_block_with_tys(&[ty, ty, ty]);
    let (done, r) = b.create_block_with_tys(&[ty, ty]);
    b.switch_to_block(entry);
    let zero = b.const_int(0, ty);
    let one = b.const_int(1, ty);
    let a = b.const_int(11, ty);
    let c = b.const_int(29, ty);
    b.jump(head, &[p[0], a, a]); // 同一个实参喂两个独立参数。
    b.switch_to_block(head);
    let more = b.icmp(IntCC::Sgt, q[0], zero);
    let n = b.isub(q[0], one);
    let next = b.iadd(q[2], c);
    b.branch(more, head, &[n, next, q[1]], done, &[q[1], q[2]]);
    b.switch_to_block(done);
    let value = b.isub(r[0], r[1]);
    b.ret(&[value]);
    b.finish().unwrap()
}

#[test]
fn argument_edges_compile_for_each_target_and_scalar_width() {
    for conv in [
        ConvName::Win64,
        ConvName::SysV64,
        ConvName::Aapcs64,
        ConvName::Lp64d,
    ] {
        for ty in [TypeId::I8, TypeId::I16, TypeId::I32, TypeId::I64] {
            let f = branch_same_target(conv, ty);
            let options = CompileOptions::off();
            let result = match conv {
                ConvName::Win64 | ConvName::SysV64 => {
                    CompileSession::new(forge_codegen::x86::TargetMachine::new())
                        .with_options(options)
                        .compile(&f)
                }
                ConvName::Aapcs64 => {
                    CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                        .with_options(options)
                        .compile(&f)
                }
                _ => CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                    .with_options(options)
                    .compile(&f),
            };
            result.unwrap_or_else(|e| panic!("{conv:?} {ty:?}: {e}"));
        }
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn branch_and_loop_edges_execute_both_paths() {
    use forge_isa_runtime::ExecutableMemory;
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let session =
            CompileSession::new(forge_codegen::x86::TargetMachine::new()).with_options(options);
        let code = session
            .compile(&branch_same_target(ConvName::Win64, TypeId::I64))
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 独立验证的 Win64 签名，所有内存保持到调用结束。
        let call =
            unsafe { memory.get_fn::<unsafe extern "win64" fn(i64, i64, i64) -> i64>(0) }.unwrap();
        assert_eq!(unsafe { call(41, 17, 1) }, 24);
        assert_eq!(unsafe { call(41, 17, 0) }, -24);
        let code = session.compile(&swap_loop(ConvName::Win64)).unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        let call = unsafe { memory.get_fn::<unsafe extern "win64" fn(i64) -> i64>(0) }.unwrap();
        for n in 0..10 {
            assert_eq!(unsafe { call(n) }, if n % 2 == 0 { 0 } else { 29 }, "n={n}");
        }
    }
}

#[test]
fn floating_point_moves_keep_every_source_operand() {
    use forge_ir::{PReg, RegClass};
    use forge_isa_runtime::machine::inst::{MachineInst, MoveOperand, OperandRole};
    for width in [32, 64] {
        let mov = forge_codegen::riscv64::Inst::make_reg_move(
            MoveOperand::Physical(PReg::new(10, RegClass::FPR(64))),
            MoveOperand::Physical(PReg::new(11, RegClass::FPR(64))),
            width,
            &Default::default(),
        )
        .unwrap();
        let ops = mov.operands();
        assert_eq!(ops.iter().filter(|o| o.role == OperandRole::Def).count(), 1);
        let sources: Vec<_> = ops
            .iter()
            .filter(|o| o.role == OperandRole::Use)
            .map(|o| mov.reg_field(o.field as usize))
            .collect();
        assert_eq!(
            sources,
            [11, 11],
            "RISC-V FSGNJ needs both sources to agree"
        );
        // 独立编码入口也必须接受构造出的物理视图。
        assert!(!forge_codegen::riscv64::encode(&mov).unwrap().is_empty());
        let mov = forge_codegen::arm64::Inst::make_reg_move(
            MoveOperand::Physical(PReg::new(2, RegClass::FPR(width))),
            MoveOperand::Physical(PReg::new(3, RegClass::FPR(width))),
            width,
            &Default::default(),
        )
        .unwrap();
        assert!(!forge_codegen::arm64::encode(&mov).unwrap().is_empty());
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn vector_edges_preserve_both_halves() {
    use forge_isa_runtime::ExecutableMemory;
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let types = TypeContext::new();
        let vector = types.vector_ty(TypeId::I64, 2);
        let mut b = FunctionBuilder::new(
            "vector_edges",
            types,
            FunctionSignature::new(
                &[
                    (TypeId::PTR, "input"),
                    (TypeId::PTR, "output"),
                    (TypeId::I64, "cond"),
                ],
                &[],
            )
            .with_calling_convention(CallConvId::builtin(ConvName::Win64)),
        );
        let (entry, p) = b.create_entry_block();
        let (done, q) = b.create_block_with_tys(&[vector, vector]);
        b.switch_to_block(entry);
        let offset = b.const_int(16, TypeId::I64);
        let second = b.gep(p[0], &[offset], TypeId::I8);
        let first = b.load(p[0], vector);
        let second = b.load(second, vector);
        let zero = b.const_int(0, TypeId::I64);
        let cond = b.icmp(IntCC::Ne, p[2], zero);
        b.branch(cond, done, &[first, second], done, &[second, first]);
        b.switch_to_block(done);
        b.store(q[0], p[1]);
        let next = b.gep(p[1], &[offset], TypeId::I8);
        b.store(q[1], next);
        b.ret(&[]);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        let call =
            unsafe { memory.get_fn::<unsafe extern "win64" fn(*const u64, *mut u64, i64)>(0) }
                .unwrap();
        let input = [11u64, 29, 41, 53];
        for cond in [0, 1] {
            let mut output = [0u64; 4];
            // SAFETY: input/output 都有 32 字节，生成函数以完整向量读写两个元素。
            unsafe {
                call(input.as_ptr(), output.as_mut_ptr(), cond);
            }
            assert_eq!(output, if cond == 1 { input } else { [41, 53, 11, 29] });
        }
    }
}
