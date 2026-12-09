//! 用实际目标执行校验奇数宽度对象的 GEP 步长、负索引与边界哨兵。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn build() -> Function {
    let types = TypeContext::new();
    let i24 = types.int_ty(24);
    let array = types.borrow_mut().array_ty(i24, 3);
    let packed = types.borrow_mut().struct_anon(vec![i24, TypeId::I8], true);
    let mut b = FunctionBuilder::new(
        "object_layout",
        types,
        FunctionSignature::new(&[(TypeId::I64, "index")], &[TypeId::I64]),
    );
    let (_, args) = b.create_entry_block();
    let raw = b.alloca_aligned(TypeId::I8, 32, 16);
    // 先填哨兵，再经 i24 数组的 GEP 写入单字节；观察位置按独立字节偏移读回。
    for offset in 0..32 {
        let offset = b.constant(i64::from(offset));
        let at = b.gep(raw, &[offset], TypeId::I8);
        let sentinel = b.constant(0xccu8);
        b.store(sentinel, at);
    }
    let zero = b.constant(0i32);
    let two = b.constant(2i8);
    let at = b.gep(raw, &[zero, two], array);
    let value = b.constant(0x11u8);
    b.store(value, at); // byte 8
    let backwards = b.ireduce(args[0], TypeId::I8);
    let at = b.gep(at, &[backwards], i24);
    let value = b.constant(0x22u8);
    b.store(value, at); // index=-1 → byte 4
    let one = b.constant(1i32);
    let at = b.gep(raw, &[one, one], packed);
    let value = b.constant(0x33u8);
    b.store(value, at); // packed stride 5 + field offset 4 → byte 9
    let mut difference = b.constant(0u8);
    for offset in 0..32 {
        let expected = match offset {
            4 => 0x22u8,
            8 => 0x11,
            9 => 0x33,
            _ => 0xcc,
        };
        let offset = b.constant(i64::from(offset));
        let at = b.gep(raw, &[offset], TypeId::I8);
        let observed = b.load(at, TypeId::I8);
        let expected = b.constant(expected);
        let delta = b.bxor(observed, expected);
        difference = b.bor(difference, delta);
    }
    let zero = b.constant(0u8);
    let good = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(good, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options);
        let compiled = session.compile(&build()).unwrap();
        assert_eq!(executor.exec(&compiled, &[u64::MAX]).unwrap(), 1);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_object_layout() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_object_layout() {
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_object_layout() {
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}

/// 文本初值经过目标编译和装载后，直接按字节检查字段与 padding。
/// 期望偏移独立写出，避免与解析器共用错误的布局公式。
fn global_module() -> Module {
    forge_ir_llvm_parser::parse_module(
        r#"target datalayout = "e-p:64:64-i24:32-i64:64"
@g = global <{[2 x i24], i8}> <{[2 x i24] [i24 66051, i24 263430], i8 7}>
define i64 @check() {
entry:
    %a = getelementptr i8, ptr @g, i32 3
    %padding = load i8, ptr %a
    %b = getelementptr i8, ptr @g, i32 4
    %second = load i8, ptr %b
    %c = getelementptr i8, ptr @g, i32 8
    %last = load i8, ptr %c
    %x = zext i8 %padding to i64
    %y = zext i8 %second to i64
    %z = zext i8 %last to i64
    %dy = xor i64 %y, 6
    %dz = xor i64 %z, 7
    %xy = or i64 %x, %dy
    %difference = or i64 %xy, %dz
    %result = xor i64 %difference, 19
    ret i64 %result
}
"#,
    )
    .unwrap()
}

fn run_globals<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let module = global_module();
        let compiled = CompileSession::new(machine())
            .with_options(options)
            .compile_module(&module)
            .unwrap();
        // 按字节聚合所有差异；任意字段或 padding 错误都必须使结果非零。
        assert_eq!(
            executor
                .exec_modules(&[&compiled], 0, "check", &[])
                .unwrap(),
            19
        );
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_global_initializers() {
    run_globals(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_global_initializers() {
    run_globals(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_global_initializers() {
    run_globals(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
