//! 整数运算共用执行框架：运行时输入、独立期望、全部输出字节和对象尾哨兵。
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine};
use code_forge::ir::util::big::Big;
use code_forge::prelude::*;
use forge_tests::exec::executor::Executor;
#[path = "../../../../backend/forge-codegen/tests/fixtures/checked_arithmetic.rs"]
#[allow(dead_code)] // 共用边界输入，不调用检查算术的期望函数。
mod inputs;

pub struct Operations {
    pub name: &'static str,
    pub ops: &'static [Opcode],
    pub widths: &'static [u32],
    pub emit: fn(&mut FunctionBuilder, Opcode, Value, Value) -> Value,
    pub expected: fn(&Big, &Big, u32, Opcode) -> Vec<u8>,
}

fn at(b: &mut FunctionBuilder, base: Value, offset: usize) -> Value {
    let offset = b.const_int(offset as i64, TypeId::PTR);
    b.iadd(base, offset)
}

fn build(bits: u32, op: Opcode, operations: &Operations) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        operations.name,
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let mut difference = b.constant(0i64);
    let size = bits.div_ceil(8) as usize;
    let src = [b.alloca(ty, 1), b.alloca(ty, 1)];
    let dst = b.alloca(TypeId::I8, (size + 4) as u32);
    for (a, c) in inputs::cases(bits) {
        let mut values = Vec::new();
        for (src, bytes) in src
            .into_iter()
            .zip([inputs::bytes(&a, bits), inputs::bytes(&c, bits)])
        {
            for (i, byte) in bytes.into_iter().enumerate() {
                // seed 从执行器传入 0；优化器只看到运行时形参，不能折叠待测算术。
                let byte = b.constant(i64::from(byte));
                let byte = b.bxor(byte, p[0]);
                let byte = b.ireduce(byte, TypeId::I8);
                let addr = at(&mut b, src, i);
                b.store(byte, addr);
            }
            values.push(b.load(src, ty));
        }
        let (a, c, expected) = (
            values[0],
            values[1],
            (operations.expected)(&a, &c, bits, op),
        );
        let value = (operations.emit)(&mut b, op, a, c);
        for i in 0..size + 4 {
            let addr = at(&mut b, dst, i);
            let poison = b.const_int(0xcc, TypeId::I8);
            b.store(poison, addr);
        }
        b.store(value, dst);
        for (i, byte) in expected.into_iter().chain([0xcc; 4]).enumerate() {
            let addr = at(&mut b, dst, i);
            let actual = b.load(addr, TypeId::I8);
            let actual = b.uextend(actual, TypeId::I64);
            let expected = b.constant(i64::from(byte));
            let diff = b.bxor(actual, expected);
            difference = b.bor(difference, diff);
        }
    }
    let zero = b.constant(0i64);
    let equal = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(equal, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

pub fn run<M: TargetMachine>(
    machine: impl Fn() -> M,
    executor: &dyn Executor,
    operations: &Operations,
) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options.clone());
        for &bits in operations.widths {
            for &op in operations.ops {
                let context = format!("{} i{bits} {op:?} {options:?}", executor.name());
                let compiled = session
                    .compile(&build(bits, op, operations))
                    .unwrap_or_else(|e| panic!("{context}: {e}"));
                eprintln!(
                    "executing {} i{bits} {op:?} {:?}",
                    executor.name(),
                    options.opt_level()
                );
                assert_eq!(executor.exec(&compiled, &[0]).unwrap(), 1, "{context}");
            }
        }
    }
}
