//! 缺少原生向量寄存器时的真实执行：循环 PHI、动态索引、packed 快照及常量端序。
use code_forge::backend::{CompileOptions, CompileSession, riscv64};
use code_forge::ir::Endianness;
use code_forge::ir::ir::mem_flags::MemFlags;
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuRiscv64Executor};

fn offset(b: &mut FunctionBuilder, base: Value, byte: usize) -> Value {
    let byte = b.const_int(byte as i64, TypeId::PTR);
    b.iadd(base, byte)
}

fn loop_phi() -> Function {
    let types = TypeContext::new();
    let vector = types.vector_ty(TypeId::I32, 4);
    let mut b = FunctionBuilder::new(
        "loop_phi",
        types,
        FunctionSignature::new(
            &[(TypeId::I64, "count"), (TypeId::I64, "index")],
            &[TypeId::I64],
        ),
    );
    let (entry, args) = b.create_entry_block();
    let initial = b.const_vector(vec![1i32, 2, 3, 4]);
    let step = b.const_vector(vec![10i32, 20, 30, 40]);
    let zero = b.constant(0i64);
    let (body, p) = b.create_block_with_params(&[(vector, "value"), (TypeId::I64, "round")]);
    let (exit, result) = b.create_block_with_params(&[(vector, "result")]);
    b.switch_to_block(entry);
    b.jump(body, &[initial, zero]);
    b.switch_to_block(body);
    let next = b.vadd(p[0], step);
    let one = b.constant(1i64);
    let round = b.iadd(p[1], one);
    let more = b.icmp(IntCC::Ult, round, args[0]);
    b.branch(more, body, &[next, round], exit, &[next]);
    b.switch_to_block(exit);
    let value = b.vextract(result[0], args[1]);
    let value = b.uextend(value, TypeId::I64);
    b.ret(&[value]);
    b.finish().unwrap()
}

fn packed_snapshot() -> Function {
    let types = TypeContext::new();
    let vector = types.vector_ty(TypeId::F32, 4);
    let integers = types.vector_ty(TypeId::I32, 4);
    let mut b = FunctionBuilder::new(
        "packed_snapshot",
        types,
        FunctionSignature::new(
            &[(TypeId::I64, "bits"), (TypeId::I64, "index")],
            &[TypeId::I64],
        ),
    );
    let (_, args) = b.create_entry_block();
    let allocation = b.alloca(TypeId::I8, 18);
    let input = offset(&mut b, allocation, 1);
    let patterns = [0x80000000u32, 0x7fc01234, 0xff801234, 0x3f800000];
    for (lane, bits) in patterns.iter().enumerate() {
        for (byte, value) in bits.to_le_bytes().iter().enumerate() {
            let at = offset(&mut b, input, lane * 4 + byte);
            let value = b.const_int(i64::from(*value), TypeId::I8);
            b.store(value, at);
        }
    }
    let loaded = b.load(input, vector);
    // 后续写入不能改变已读取的向量 SSA；不能在使用点重新读原外部对象。
    for byte in 0..16 {
        let at = offset(&mut b, input, byte);
        let zero = b.const_int(0, TypeId::I8);
        b.store(zero, at);
    }
    let bits = b.ireduce(args[0], TypeId::I32);
    let inserted = b.bitcast(bits, TypeId::F32);
    let vector = b.vinsert(loaded, inserted, args[1]);
    let vector = b.vneg(vector);
    let vector = b.vabs(vector);
    let vector = b.vbitcast(vector, integers);
    let output = b.alloca(TypeId::I8, 18);
    for byte in 0..18 {
        let at = offset(&mut b, output, byte);
        let marker = b.const_int(0xcc, TypeId::I8);
        b.store(marker, at);
    }
    let packed = offset(&mut b, output, 1);
    b.store(vector, packed);
    // 独立字节期望包含两端哨兵和 NaN 载荷；夹具实参 bits=0x13579bdf、index=2。
    let expected: Vec<_> = [0x00000000u32, 0x7fc01234, 0x13579bdf, 0x3f800000]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let expected: Vec<_> = [0xcc].into_iter().chain(expected).chain([0xcc]).collect();
    let mut difference = b.constant(0i64);
    for (byte, expected) in expected.into_iter().enumerate() {
        let at = offset(&mut b, output, byte);
        let actual = b.load(at, TypeId::I8);
        let actual = b.uextend(actual, TypeId::I64);
        let expected = b.constant(i64::from(expected));
        let delta = b.bxor(actual, expected);
        difference = b.bor(difference, delta);
    }
    let zero = b.constant(0i64);
    let equal = b.icmp(IntCC::Eq, difference, zero);
    let equal = b.uextend(equal, TypeId::I64);
    b.ret(&[equal]);
    b.finish().unwrap()
}

fn constant_endian() -> Function {
    let types = TypeContext::new();
    let vector = types.vector_ty(TypeId::I32, 2);
    let bytes = types.vector_ty(TypeId::I8, 8);
    let mut b = FunctionBuilder::new(
        "constant_endian",
        types,
        FunctionSignature::new(&[(TypeId::I64, "index")], &[TypeId::I64]),
    );
    let (_, args) = b.create_entry_block();
    let source = b.const_vector_bytes_endian(
        vec![1, 2, 3, 4, 0x55, 0x66, 0x77, 0x88],
        vector,
        Endianness::Big,
    );
    let source = b.vbitcast(source, bytes);
    let value = b.vextract(source, args[0]);
    let value = b.uextend(value, TypeId::I64);
    b.ret(&[value]);
    b.finish().unwrap()
}

fn memory_endian(write: bool) -> Function {
    let types = TypeContext::new();
    let vector = types.vector_ty(TypeId::I16, 3);
    let bytes = types.vector_ty(TypeId::I8, 6);
    let mut b = FunctionBuilder::new(
        "memory_endian",
        types,
        FunctionSignature::new(&[(TypeId::I64, "index")], &[TypeId::I64]),
    );
    let (_, args) = b.create_entry_block();
    let allocation = b.alloca(TypeId::I8, 8);
    let packed = offset(&mut b, allocation, 1);
    let value = if write {
        let source = b.const_vector(vec![0x0102i16, 0x0304, 0x0506]);
        b.store(source, packed);
        b.load(packed, bytes)
    } else {
        for (byte, value) in [1i64, 2, 3, 4, 5, 6].into_iter().enumerate() {
            let at = offset(&mut b, packed, byte);
            let value = b.const_int(value, TypeId::I8);
            b.store(value, at);
        }
        let source = b.load(packed, vector);
        b.vbitcast(source, bytes)
    };
    let lane = b.vextract(value, args[0]);
    let lane = b.uextend(lane, TypeId::I64);
    b.ret(&[lane]);
    let mut f = b.finish().unwrap();
    let memory = f
        .dfg
        .insts()
        .find(|(_, d)| {
            if write {
                d.opcode == Opcode::Store
                    && d.operands.first().and_then(|v| f.dfg.value_type(*v)) == Some(vector)
            } else {
                d.opcode == Opcode::Load
                    && d.results.first().and_then(|v| f.dfg.value_type(*v)) == Some(vector)
            }
        })
        .map(|(id, _)| id)
        .unwrap();
    f.dfg.inst_mut(memory).mem_flags = MemFlags::BIG_ENDIAN;
    f
}

#[test]
fn riscv64_vector_scalarize() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("向量标量化验收需要 qemu-system-riscv64");
    let mut cases = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("o2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let session = CompileSession::new(riscv64::TargetMachine::new()).with_options(options);
        let loop_code = session.compile(&loop_phi()).unwrap();
        for (index, expected) in [31u64, 62, 93, 124].into_iter().enumerate() {
            cases.push(CaseResult::observe(
                format!("{level}/loop/index={index}"),
                || {
                    assert_eq!(
                        QemuRiscv64Executor
                            .exec(&loop_code, &[3, index as u64])
                            .unwrap(),
                        expected
                    );
                    Outcome::Executed
                },
            ));
        }
        let packed_code = session.compile(&packed_snapshot()).unwrap();
        cases.push(CaseResult::observe(
            format!("{level}/packed-snapshot"),
            || {
                assert_eq!(
                    QemuRiscv64Executor
                        .exec(&packed_code, &[0x13579bdf, 2])
                        .unwrap(),
                    1
                );
                Outcome::Executed
            },
        ));
        let endian_code = session.compile(&constant_endian()).unwrap();
        for (index, expected) in [4u64, 3, 2, 1, 0x88, 0x77, 0x66, 0x55]
            .into_iter()
            .enumerate()
        {
            cases.push(CaseResult::observe(
                format!("{level}/big-constant/index={index}"),
                || {
                    assert_eq!(
                        QemuRiscv64Executor
                            .exec(&endian_code, &[index as u64])
                            .unwrap(),
                        expected
                    );
                    Outcome::Executed
                },
            ));
        }
        for (write, expected) in [
            (false, [2u64, 1, 4, 3, 6, 5]),
            (true, [1u64, 2, 3, 4, 5, 6]),
        ] {
            let code = session.compile(&memory_endian(write)).unwrap();
            for (index, expected) in expected.into_iter().enumerate() {
                cases.push(CaseResult::observe(
                    format!("{level}/memory-big/write={write}/index={index}"),
                    || {
                        assert_eq!(
                            QemuRiscv64Executor.exec(&code, &[index as u64]).unwrap(),
                            expected
                        );
                        Outcome::Executed
                    },
                ));
            }
        }
    }
    let report = MatrixReport::new("riscv64_vector_scalarize", cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 50, "{report:?}");
}
