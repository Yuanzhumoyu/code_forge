//! 直接检查最终预留循环，并用独立指令解释器强制首次 SC 失败。
//! 普通一次成功不能证明强 CAS；访问哨兵、重读失配和高位规范化分别核验。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;
use object::{Object, ObjectSection};
use std::process::Command;

fn fragment(
    bits: u32,
    success: Ordering,
    failure: Ordering,
    weak: bool,
    level: forge_opt::OptimizationLevel,
    pressure: bool,
) -> [u32; 4] {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut parameters = vec![(TypeId::PTR, "p"), (ty, "expected"), (ty, "new")];
    if pressure {
        parameters.extend((0..28).map(|_| (TypeId::I64, "live")));
    }
    let mut b = FunctionBuilder::new(
        "cas",
        types,
        FunctionSignature::new(&parameters, &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let old = b.cmpxchg(p[0], p[1], p[2], success, failure, weak);
    let mut result = if bits == 64 {
        old
    } else {
        b.uextend(old, TypeId::I64)
    };
    for &value in &p[3..] {
        result = b.iadd(result, value);
    }
    b.ret(&[result]);
    let compiled = CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
        .with_options(
            CompileOptions::speed(level)
                .with_target_features(forge_codegen::TargetFeatures::from_names(["a"]).unwrap()),
        )
        .compile(&b.finish().unwrap())
        .unwrap();
    // 此夹具只发射完整的 32 位指令；尾部字节必须拒绝，不能静默丢弃。
    let (instructions, remaining) = compiled.function.code.as_chunks::<4>();
    assert!(remaining.is_empty());
    let words: Vec<_> = instructions
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect();
    let loops: Vec<_> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| **word & 0x7f == 0x2f && **word >> 27 == 2)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(loops.len(), 1);
    let start = loops[0];
    if bits == 32 {
        // LR.W 的符号扩展必须由真实准备指令兑现，不能靠输入高位偶然正确。
        let expected = words[..start]
            .iter()
            .rev()
            .find(|word| (**word >> 7) & 31 == 6)
            .unwrap();
        assert_eq!(*expected & 0x7f, 0x1b);
        assert_eq!(*expected >> 20, 0);
    }
    words[start..start + 4].try_into().unwrap()
}

fn branch_offset(word: u32) -> i64 {
    let raw = ((word >> 31) << 12)
        | (((word >> 7) & 1) << 11)
        | (((word >> 25) & 63) << 5)
        | (((word >> 8) & 15) << 1);
    ((raw as i32) << 19 >> 19) as i64
}

fn check_layout(words: [u32; 4], bits: u32, aq_rl: u32, release: u32) {
    let [lr, compare, sc, retry] = words;
    assert_eq!(lr & 0x7f, 0x2f);
    assert_eq!(lr >> 27, 2);
    assert_eq!((lr >> 25) & 3, aq_rl);
    assert_eq!((lr >> 12) & 7, if bits == 32 { 2 } else { 3 });
    assert_eq!((lr >> 7) & 31, 28);
    assert_eq!((lr >> 15) & 31, 5);
    assert_eq!((lr >> 20) & 31, 0);
    assert_eq!(sc & 0x7f, 0x2f);
    assert_eq!(sc >> 27, 3);
    assert_eq!((sc >> 25) & 3, release);
    assert_eq!((sc >> 12) & 7, (lr >> 12) & 7);
    assert_eq!((sc >> 7) & 31, 29);
    assert_eq!((sc >> 15) & 31, (lr >> 15) & 31);
    assert_eq!((sc >> 20) & 31, 7);
    for branch in [compare, retry] {
        assert_eq!(branch & 0x7f, 0x63);
        assert_eq!((branch >> 12) & 7, 1);
    }
    assert_eq!((compare >> 15) & 31, 28);
    assert_eq!((compare >> 20) & 31, 6);
    assert_eq!(branch_offset(compare), 12);
    assert_eq!((retry >> 15) & 31, 29);
    assert_eq!((retry >> 20) & 31, 0);
    assert_eq!(branch_offset(retry), -12);
}

fn execute(
    words: [u32; 4],
    bits: u32,
    initial: u64,
    expected: u64,
    replacement: u64,
    lose_first: bool,
    change_after_loss: Option<u64>,
) -> (u64, u64, usize, usize) {
    let bytes = (bits / 8) as usize;
    let mut memory = [0xa5u8; 24];
    let store = |memory: &mut [u8; 24], value: u64| {
        memory[8..8 + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
    };
    store(&mut memory, initial);
    let load = |memory: &[u8; 24]| {
        let mut value = [0u8; 8];
        value[..bytes].copy_from_slice(&memory[8..8 + bytes]);
        u64::from_le_bytes(value)
    };
    let normalize = |value: u64| {
        if bits == 32 {
            value as u32 as i32 as i64 as u64
        } else {
            value
        }
    };
    let mut regs = [0u64; 32];
    regs[5] = 8;
    regs[6] = normalize(expected);
    regs[7] = replacement;
    let (mut pc, mut reads, mut attempts, mut reservation) = (0i64, 0, 0, false);
    for _ in 0..32 {
        if pc == 16 {
            assert!(
                memory[..8]
                    .iter()
                    .chain(&memory[8 + bytes..])
                    .all(|&b| b == 0xa5)
            );
            return (regs[28], load(&memory), reads, attempts);
        }
        assert!((0..16).contains(&pc) && pc % 4 == 0);
        let word = words[(pc / 4) as usize];
        let rd = ((word >> 7) & 31) as usize;
        let rs1 = ((word >> 15) & 31) as usize;
        let rs2 = ((word >> 20) & 31) as usize;
        match word & 0x7f {
            0x2f => {
                assert_eq!(regs[rs1], 8);
                match word >> 27 {
                    2 => {
                        regs[rd] = normalize(load(&memory));
                        reservation = true;
                        reads += 1;
                    }
                    3 => {
                        attempts += 1;
                        if !reservation || (lose_first && attempts == 1) {
                            // 规范只保证失败状态非零，不能把它与固定的 1 比较。
                            regs[rd] = 7;
                            if let Some(value) = change_after_loss {
                                store(&mut memory, value);
                            }
                        } else {
                            store(&mut memory, regs[rs2]);
                            regs[rd] = 0;
                        }
                        reservation = false;
                    }
                    _ => panic!("非预留指令"),
                }
                pc += 4;
            }
            0x63 => {
                pc += if regs[rs1] != regs[rs2] {
                    branch_offset(word)
                } else {
                    4
                }
            }
            _ => panic!("LR／SC 片段出现额外指令"),
        }
    }
    panic!("预留循环没有结束")
}

#[test]
fn cas_query_emission_and_compilation_require_the_declared_extension() {
    use forge_codegen::{TargetFeatures, TargetMachine, VerifyLevel};
    use forge_isa_runtime::ctx::LowerCtx;
    let machine = forge_codegen::riscv64::TargetMachine::new();
    for bits in [8, 16, 32, 64] {
        let types = TypeContext::new();
        let ty = types.int_ty(bits);
        let mut b = FunctionBuilder::new(
            "feature_cas",
            types.clone(),
            FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "expected"), (ty, "new")], &[ty]),
        );
        let (_, p) = b.create_entry_block();
        let old = b.cmpxchg(
            p[0],
            p[1],
            p[2],
            Ordering::Release,
            Ordering::Acquire,
            false,
        );
        b.ret(&[old]);
        let function = b.finish().unwrap();
        let atomic = function
            .dfg
            .insts()
            .find(|(_, d)| d.opcode == Opcode::Cmpxchg)
            .unwrap()
            .1
            .atomic_info()
            .unwrap();
        for features in [&[][..], &["a"][..]] {
            let supported = bits >= 32 && !features.is_empty();
            let target_features = TargetFeatures::from_names(features.iter().copied()).unwrap();
            let mut ctx = LowerCtx::new();
            ctx.type_store = Some(types.borrow().clone());
            ctx.type_map = machine.reg_info().type_map().to_vec();
            ctx.target_features = target_features.clone();
            ctx.current_atomic = atomic;
            let values: Vec<_> = [TypeId::PTR, ty, ty, ty]
                .into_iter()
                .map(|ty| {
                    let value = ctx.alloc_xreg(ctx.reg_class_for(&ty));
                    ctx.set_value_desc(value, ty);
                    value
                })
                .collect();
            assert_eq!(
                machine.lowering().has_declared_rule(
                    &Opcode::Cmpxchg,
                    &values[..3],
                    &values[3..],
                    &ctx
                ),
                supported
            );
            assert_eq!(
                machine
                    .lowering()
                    .lower_inst(&Opcode::Cmpxchg, &values[..3], &values[3..], &mut ctx)
                    .is_ok(),
                supported
            );
            // 关闭可选 IR 校验也不能绕过扩展要求；产物继续携带实际请求。
            let result = CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                .with_options(
                    CompileOptions::off()
                        .with_verify(VerifyLevel::Off)
                        .with_target_features(target_features),
                )
                .compile(&function);
            assert_eq!(result.is_ok(), supported, "{bits}/{features:?}: {result:?}");
            if supported {
                assert_eq!(
                    result
                        .unwrap()
                        .signature
                        .target
                        .features()
                        .names()
                        .collect::<Vec<_>>(),
                    ["a"]
                );
            }
        }
    }
}

#[test]
fn final_cas_loops_preserve_ordering_width_retry_and_register_pressure() {
    use Ordering::*;
    for bits in [32, 64] {
        for success in [
            Monotonic,
            Acquire,
            Release,
            AcquireRelease,
            SequentiallyConsistent,
        ] {
            for failure in [Monotonic, Acquire, SequentiallyConsistent] {
                let seq = success == SequentiallyConsistent || failure == SequentiallyConsistent;
                let acquire = matches!(success, Acquire | AcquireRelease) || failure == Acquire;
                let release = seq || matches!(success, Release | AcquireRelease);
                for weak in [false, true] {
                    for level in [
                        forge_opt::OptimizationLevel::O0,
                        forge_opt::OptimizationLevel::O2,
                    ] {
                        let words = fragment(bits, success, failure, weak, level, false);
                        check_layout(
                            words,
                            bits,
                            if seq {
                                3
                            } else if acquire {
                                2
                            } else {
                                0
                            },
                            u32::from(release),
                        );
                        let value = if bits == 32 {
                            0xf123_4567
                        } else {
                            0xf123_4567_89ab_cdef
                        };
                        let old = if bits == 32 {
                            value as u32 as i32 as i64 as u64
                        } else {
                            value
                        };
                        assert_eq!(
                            execute(words, bits, value, value, 0x7654, true, None),
                            (old, 0x7654, 2, 2)
                        );
                        assert_eq!(
                            execute(words, bits, value, 3, 0x7654, false, None),
                            (old, value, 1, 0)
                        );
                        assert_eq!(
                            execute(words, bits, value, value, 0x7654, true, Some(9)),
                            (9, 9, 2, 1)
                        );
                    }
                }
            }
        }
        let words = fragment(
            bits,
            Release,
            Acquire,
            true,
            forge_opt::OptimizationLevel::O2,
            true,
        );
        check_layout(words, bits, 2, 1);
    }
}

#[test]
fn reservation_instruction_encodings_match_independent_llvm() {
    let mut sources = Vec::new();
    for width in ["w", "d"] {
        for suffix in ["", ".aq", ".rl", ".aqrl"] {
            sources.extend([
                format!("lr.{width}{suffix} x28, (x5)"),
                format!("sc.{width}{suffix} x29, x7, (x5)"),
            ]);
        }
    }
    // 使用 Clang 集成汇编器；LLVM 的 Windows 安装并不都交付 llvm-mc。
    // 对象读取器只提取独立产物的 .text，期望字节不经过 Forge 编码器。
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/riscv-cas-llvm")
        .join(format!("{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    let source = directory.join("cas.s");
    let binary = directory.join("cas.o");
    std::fs::write(&source, format!(".text\n{}\n", sources.join("\n"))).unwrap();
    let mut command = Command::new(forge_test_model::tools::llvm("clang"));
    command
        .args([
            "-target",
            "riscv64-unknown-linux-gnu",
            "-march=rv64gc",
            "-c",
        ])
        .arg(&source)
        .arg("-o")
        .arg(&binary);
    let output = command.output().unwrap();
    std::fs::write(
        directory.join("clang.log"),
        format!(
            "{command:?}\n{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = std::fs::read(binary).unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    let expected = object.section_by_name(".text").unwrap().data().unwrap();
    let (instructions, remaining) = expected.as_chunks::<4>();
    assert!(remaining.is_empty());
    assert_eq!(instructions.len(), sources.len());
    for (source, expected) in sources.iter().zip(instructions) {
        let inst = forge_codegen::riscv64::assemble(source).unwrap();
        assert_eq!(
            forge_codegen::riscv64::encode(&inst).unwrap(),
            expected,
            "{source}"
        );
    }
}
