#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::arch::x86::*;
    use crate::pipeline::compiler::CompileSession;
    use forge_ir::{FunctionSignature, TypeContext, TypeId};

    /// 端到端：IR → DSL lowering → regalloc → frame → encode 全链路。
    #[test]
    fn e2e_compile_add() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut builder = crate::FunctionBuilder::new("add", TypeContext::new(), sig);
        let (entry, params) =
            builder.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
        builder.switch_to_block(entry);
        let sum = builder.iadd(params[0], params[1]);
        builder.ret(&[sum]);
        let func = builder.finish().expect("build");
        let compiler = CompileSession::new(TargetMachine::new());
        let compiled = compiler.compile(&func).expect("compile add").function;
        eprintln!("ISA-DSL e2e add ({} bytes):", compiled.code.len());
        for (i, &byte) in compiled.code.iter().enumerate() {
            eprint!("{byte:02x} ");
            if (i + 1) % 16 == 0 {
                eprintln!();
            }
        }
        eprintln!();
        assert!(!compiled.code.is_empty(), "生成代码非空");
        assert!(
            !compiled.code.contains(&0x55),
            "纯叶子无栈函数应走无帧快路径，不再发射 push rbp"
        );
        assert!(compiled.code.contains(&0xC3), "ret");
    }

    /// 全架构对称性验证：ARM64 / RISC-V64 / RISC-V32（FrameLayoutKind::Inside）的
    /// 纯叶子函数同样命中 `omit_frame`，序言零栈帧、尾声直出 ret。
    #[test]
    fn inside_leaf_omits_frame_on_arm64_and_riscv() {
        let build_add = |ty: TypeId| {
            let sig = FunctionSignature::new(&[(ty, "a"), (ty, "b")], &[ty]);
            let mut builder = crate::FunctionBuilder::new("leaf_add", TypeContext::new(), sig);
            let (entry, params) = builder.create_block_with_params(&[(ty, "a"), (ty, "b")]);
            builder.switch_to_block(entry);
            let sum = builder.iadd(params[0], params[1]);
            builder.ret(&[sum]);
            builder.finish().expect("build leaf_add")
        };

        let f64 = build_add(TypeId::I64);
        let arm_code = CompileSession::new(crate::arch::arm64::TargetMachine::new())
            .compile(&f64)
            .expect("compile arm64 leaf_add")
            .function
            .code;
        assert!(
            arm_code.len() <= 12,
            "ARM64 纯叶子函数应省略栈帧（实际 {} 字节: {:02x?})",
            arm_code.len(),
            arm_code
        );
        assert_eq!(
            &arm_code[arm_code.len() - 4..],
            &0xd65f_03c0u32.to_le_bytes(),
            "ARM64 尾声应直出 RET"
        );

        let rv64_code = CompileSession::new(crate::arch::riscv64::TargetMachine::new())
            .compile(&f64)
            .expect("compile riscv64 leaf_add")
            .function
            .code;
        assert!(
            rv64_code.len() <= 12,
            "RISC-V64 纯叶子函数应省略栈帧（实际 {} 字节: {:02x?})",
            rv64_code.len(),
            rv64_code
        );
        assert_eq!(
            &rv64_code[rv64_code.len() - 4..],
            &0x0000_8067u32.to_le_bytes(),
            "RISC-V64 尾声应直出 JALR x0, x1, 0"
        );

        let f32 = build_add(TypeId::I32);
        let rv32_code = CompileSession::new(crate::arch::riscv32::TargetMachine::new())
            .compile(&f32)
            .expect("compile riscv32 leaf_add")
            .function
            .code;
        assert!(
            rv32_code.len() <= 12,
            "RISC-V32 纯叶子函数应省略栈帧（实际 {} 字节: {:02x?})",
            rv32_code.len(),
            rv32_code
        );
        assert_eq!(
            &rv32_code[rv32_code.len() - 4..],
            &0x0000_8067u32.to_le_bytes(),
            "RISC-V32 尾声应直出 JALR x0, x1, 0"
        );
    }

    /// 虚拟寄存器 `MemRef` 寻址模板 + x86 `LEA` 乘加融合验证：
    /// `(x << 1) + x` 与 `(x << 2) + y` 应折叠为单条 `LEA_R64_SIB`（含 0x8D 操作码）并真执行正确。
    #[cfg(all(target_arch = "x86_64", feature = "jit"))]
    #[test]
    fn x86_vreg_memref_fuses_shift_add_into_single_lea() {
        use forge_ir::Module;
        ensure_registered();
        let mut m = Module::new();
        {
            let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("mul3_lea", TypeContext::new(), sig);
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            let one = b.const_int(1, TypeId::I64);
            let shl = b.ishl(p[0], one);
            let sum = b.iadd(shl, p[0]);
            b.ret(&[sum]);
            m.add_function(b.finish().expect("build mul3_lea"));
        }
        {
            let sig =
                FunctionSignature::new(&[(TypeId::I64, "x"), (TypeId::I64, "y")], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("scale4_add", TypeContext::new(), sig);
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            let two = b.const_int(2, TypeId::I64);
            let shl = b.ishl(p[0], two);
            let sum = b.iadd(p[1], shl);
            b.ret(&[sum]);
            m.add_function(b.finish().expect("build scale4_add"));
        }
        let compiled_mul3 = CompileSession::new(TargetMachine::new())
            .compile(m.get_function(forge_ir::FuncRef::new(0)))
            .expect("compile mul3_lea")
            .function;
        assert!(
            compiled_mul3.code.contains(&0x8D),
            "mul3_lea 应生成 LEA (0x8D): {:02x?}",
            compiled_mul3.code
        );
        assert!(
            compiled_mul3.code.len() <= 10,
            "mul3_lea 纯叶子 + 单条 LEA 应极紧凑（实际 {} 字节: {:02x?})",
            compiled_mul3.code.len(),
            compiled_mul3.code
        );
        let mut jit = crate::jit::JitLoader::new(TargetMachine::new());
        jit.compile_module(&m).expect("jit compile");
        let f_mul3 = jit
            .bind::<extern "C" fn(i64) -> i64>("mul3_lea")
            .expect("bind mul3_lea");
        let f_scale4 = jit
            .bind::<extern "C" fn(i64, i64) -> i64>("scale4_add")
            .expect("bind scale4_add");
        for x in [-100i64, -1, 0, 1, 7, 12345] {
            // SAFETY: 纯整数算术函数，无内存副作用。
            assert_eq!(unsafe { f_mul3.call(x) }, x.wrapping_mul(3));
            assert_eq!(
                unsafe { f_scale4.call(x, 19) },
                x.wrapping_mul(4).wrapping_add(19)
            );
        }
    }

    /// 全发行 ISA `[[lower.BrCmp]]` 对齐验证：ARM64 与 RISC-V64/32 的条件比较分支
    /// 跳过布尔物化，直接生成紧凑的比较分支指令序列。
    #[test]
    fn arm64_and_riscv_fuse_branch_compare() {
        let build_max = |ty: TypeId| {
            let sig = FunctionSignature::new(&[(ty, "a"), (ty, "b")], &[ty]);
            let mut b = crate::FunctionBuilder::new("max_brcmp", TypeContext::new(), sig);
            let (entry, p) = b.create_entry_block();
            let then_b = b.create_block();
            let else_b = b.create_block();
            b.switch_to_block(entry);
            let lt = b.icmp(forge_ir::IntCC::Slt, p[0], p[1]);
            b.branch(lt, then_b, &[], else_b, &[]);
            b.switch_to_block(then_b);
            b.ret(&[p[1]]);
            b.switch_to_block(else_b);
            b.ret(&[p[0]]);
            b.finish().expect("build max_brcmp")
        };
        let f64 = build_max(TypeId::I64);
        let o2 = crate::CompileOptions::speed(forge_opt::OptimizationLevel::O2);
        let arm_code = CompileSession::new(crate::arch::arm64::TargetMachine::new())
            .with_options(o2.clone())
            .compile(&f64)
            .expect("arm64 max_brcmp")
            .function
            .code;
        // 融合后无需 LSLV/LSRV/MOVZ/CSEL/CBZ 布尔物化：整函数应 ≤ 68 字节且不含 CBZX（高字节 0xB4）。
        assert!(
            arm_code.len() <= 68,
            "ARM64 BrCmp 融合后应紧凑（实际 {} 字节: {:02x?})",
            arm_code.len(),
            arm_code
        );
        assert!(
            !arm_code.as_chunks::<4>().0.iter().any(|w| w[3] == 0xB4),
            "ARM64 BrCmp 融合后不应发射 CBZX: {:02x?}",
            arm_code
        );
        let rv64_code = CompileSession::new(crate::arch::riscv64::TargetMachine::new())
            .with_options(o2.clone())
            .compile(&f64)
            .expect("riscv64 max_brcmp")
            .function
            .code;
        assert!(
            rv64_code.len() <= 68,
            "RISC-V64 BrCmp 融合后应紧凑（实际 {} 字节: {:02x?})",
            rv64_code.len(),
            rv64_code
        );
        let f32 = build_max(TypeId::I32);
        let rv32_code = CompileSession::new(crate::arch::riscv32::TargetMachine::new())
            .with_options(o2)
            .compile(&f32)
            .expect("riscv32 max_brcmp")
            .function
            .code;
        assert!(
            rv32_code.len() <= 68,
            "RISC-V32 BrCmp 融合后应紧凑（实际 {} 字节: {:02x?})",
            rv32_code.len(),
            rv32_code
        );
    }

    /// ARM64 `Iadd(Ishl(x, 1), x)`（即 `x * 3` 经 AeGraph 强度削减后的形态）应融合为单条 `ADD_LSLX` + `RET`（8 字节）。
    #[test]
    fn arm64_fuses_shifted_add_into_single_add_lslx() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = forge_ir::FunctionBuilder::new("mul3_arm64", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let c3 = b.const_int(3i64, TypeId::I64);
        let r = b.imul(p[0], c3);
        b.ret(&[r]);
        let func = b.finish().expect("build mul3_arm64");

        let o2 = crate::CompileOptions::speed(forge_opt::OptimizationLevel::O2);
        let code = CompileSession::new(crate::arch::arm64::TargetMachine::new())
            .with_options(o2)
            .compile(&func)
            .expect("arm64 mul3")
            .function
            .code;
        // 纯叶子无帧 + ADD_LSLX Xd, X0, X0, #1 + (可选 MOV X0, Xd) + RET ≤ 12 字节
        assert!(
            code.len() <= 12,
            "ARM64 x*3 应融合为单条 ADD_LSLX（实际 {} 字节: {:02x?}）",
            code.len(),
            code
        );
        // 首指令应为 ADD_LSLX Xd, X0, X0, LSL #1（高 27 位固定为 0x8B000400，低 5 位为目标寄存器 Rd）
        let first_word = u32::from_le_bytes(code[0..4].try_into().unwrap());
        assert_eq!(
            first_word & !0x1Fu32,
            0x8B00_0400u32,
            "首指令应为 ADD Xd, X0, X0, LSL #1 (实际 {first_word:#010x}): {:02x?}",
            code
        );
    }

    /// 编译 const42 并打印字节（不执行——用于调试 JIT 崩溃）。
    #[test]
    fn e2e_compile_const_print() {
        use forge_ir::{Module, TypeId};
        ensure_registered();
        let mut m = Module::new();
        {
            let sig = FunctionSignature::new(&[], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("const42", TypeContext::new(), sig);
            b.create_block_here();
            let v = b.constant(42i64);
            b.ret(&[v]);
            m.add_function(b.finish().expect("build"));
        }
        let compiler = CompileSession::new(TargetMachine::new());
        let func = m.get_function(forge_ir::FuncRef::new(0));
        let cf = compiler.compile(func).expect("compile const42").function;
        eprintln!("const42 code ({} bytes):", cf.code.len());
        for (i, &byte) in cf.code.iter().enumerate() {
            eprint!("{byte:02x} ");
            if (i + 1) % 16 == 0 {
                eprintln!();
            }
        }
        eprintln!();
    }

    /// 端到端 + JIT 执行：DSL 后端编译并运行 fn const42() -> i64 { 42 }。
    #[cfg(all(target_arch = "x86_64", feature = "jit"))]
    #[test]
    fn e2e_jit_run_const() {
        use forge_ir::{Module, TypeId};
        ensure_registered();
        let mut m = Module::new();
        {
            let sig = FunctionSignature::new(&[], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("const42", TypeContext::new(), sig);
            b.create_block_here();
            let v = b.constant(42i64);
            b.ret(&[v]);
            m.add_function(b.finish().expect("build"));
        }
        let mut jit = crate::jit::JitLoader::new(TargetMachine::new());
        jit.compile_module(&m).expect("module compile");
        let f = jit
            .bind::<extern "C" fn() -> i64>("const42")
            .expect("const42");
        // SAFETY: callee 只返回整数常量，没有外部内存访问。
        assert_eq!(
            unsafe { f.call() },
            42,
            "ISA-DSL JIT 执行 const42 应返回 42"
        );
    }

    /// 端到端 + JIT 执行：fn add(a: i64, b: i64) -> i64 { a + b }。
    #[cfg(all(target_arch = "x86_64", feature = "jit"))]
    #[test]
    fn e2e_jit_run_add() {
        use forge_ir::{Module, TypeId};
        ensure_registered();
        let mut m = Module::new();
        {
            let sig =
                FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
            let mut b = crate::FunctionBuilder::new("add", TypeContext::new(), sig);
            let (entry, params) =
                b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
            b.switch_to_block(entry);
            let sum = b.iadd(params[0], params[1]);
            b.ret(&[sum]);
            m.add_function(b.finish().expect("build"));
        }
        let mut jit = crate::jit::JitLoader::new(TargetMachine::new());
        jit.compile_module(&m).expect("module compile");
        let f = jit
            .bind::<extern "C" fn(i64, i64) -> i64>("add")
            .expect("add");
        // SAFETY: 上面的 IR 仅做整数加法，输入与返回均为无额外有效值约束的 i64。
        assert_eq!(unsafe { f.call(2, 3) }, 5, "ISA-DSL JIT add(2,3) 应返回 5");
        assert_eq!(
            unsafe { f.call(-7, 100) },
            93,
            "ISA-DSL JIT add(-7,100) 应返回 93"
        );
    }
}
