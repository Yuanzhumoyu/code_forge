//! 独立 ABI 参照：Rust 编译器生成 SysV/Win64 调用者或被调者，Forge 作为另一侧。
//! 显式 extern 约定允许在同一 x64 宿主执行两种 ABI，避免双方共享错误分类仍自洽。
//! 覆盖整数聚合与明确的间接指针契约；不将结果推广为混合聚合分类或其他架构的 ABI 支持。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]

use forge_codegen::CompileSession;
use forge_ir::{CallConvId, ConvName, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_isa_runtime::ExecutableMemory;

#[repr(C)]
#[derive(Clone, Copy)]
struct Triple {
    a: i64,
    b: i64,
    c: i64,
}

extern "sysv64" fn native_stack_aggregates(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    stack: i64,
    first: Triple,
    second: Triple,
) -> i64 {
    stack + first.a * 10 + second.c * 100
}

fn sysv(params: &[(TypeId, &str)], rets: &[TypeId]) -> FunctionSignature {
    FunctionSignature::new(params, rets)
        .with_calling_convention(CallConvId::builtin(ConvName::SysV64))
}

fn compile(builder: FunctionBuilder) -> ExecutableMemory {
    let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .compile(&builder.finish().unwrap())
        .unwrap();
    assert!(
        code.function.relocations.is_empty(),
        "夹具只使用绝对地址间接调用"
    );
    ExecutableMemory::new(&code.function.code).unwrap()
}

/// 五个整数后只剩 R9：宽整数必须整体落栈，后续标量仍可使用 R9。
/// 独立 Rust 调用者同时检查高低半部，避免只读低肢也偶然通过。
#[test]
fn native_caller_passes_whole_wide_integer_on_stack() {
    for options in [
        forge_codegen::CompileOptions::off(),
        forge_codegen::CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut params = vec![(TypeId::I64, "prefix"); 5];
        params.extend([(TypeId::I128, "wide"), (TypeId::I64, "tail")]);
        let mut b = FunctionBuilder::new(
            "wide_stack",
            TypeContext::new(),
            sysv(&params, &[TypeId::I64]),
        );
        let (_, p) = b.create_entry_block();
        let low = b.ireduce(p[5], TypeId::I64);
        let shift = b.const_int(64, TypeId::I128);
        let high = b.ushr(p[5], shift);
        let high = b.ireduce(high, TypeId::I64);
        let sum = b.iadd(low, high);
        let sum = b.iadd(sum, p[6]);
        b.ret(&[sum]);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        let mem = ExecutableMemory::new(&code.function.code).unwrap();
        let call: extern "sysv64" fn(i64, i64, i64, i64, i64, i128, i64) -> i64 =
            unsafe { std::mem::transmute(mem.as_ptr()) };
        assert_eq!(call(0, 0, 0, 0, 0, (13i128 << 64) | 7, 11), 31);
    }
}

extern "sysv64" fn native_wide_transform(value: i128) -> i128 {
    value.wrapping_add((17i128 << 64) | 5)
}

/// 独立 LLVM 两侧分别验收整数对入口和返回；进位及不同高低肢能检测顺序错误。
#[test]
fn wide_integer_register_argument_and_return_match_native_sysv() {
    let input = (13i128 << 64) | u64::MAX as i128;
    let expected = (31i128 << 64) | 4;
    for options in [
        forge_codegen::CompileOptions::off(),
        forge_codegen::CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut b = FunctionBuilder::new(
            "wide_receive_return",
            TypeContext::new(),
            sysv(&[(TypeId::I128, "value")], &[TypeId::I128]),
        );
        let (_, p) = b.create_entry_block();
        let delta = b.const_int((17i128 << 64) | 5, TypeId::I128);
        let result = b.iadd(p[0], delta);
        b.ret(&[result]);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options.clone())
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 入口/返回是显式 SysV i128，生成代码不访问外部内存。
        let function: unsafe extern "sysv64" fn(i128) -> i128 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { function(input) }, expected);

        let mut b =
            FunctionBuilder::new("wide_call", TypeContext::new(), sysv(&[], &[TypeId::I64]));
        b.create_entry_block();
        let address = b.constant(native_wide_transform as *const () as usize as u64);
        let target = b.inttoptr(address, TypeId::PTR);
        let value = b.const_int(input, TypeId::I128);
        let result = b.call_indirect(target, &[value], &[TypeId::I128])[0];
        let low = b.ireduce(result, TypeId::I64);
        let shift = b.const_int(64, TypeId::I128);
        let high = b.ushr(result, shift);
        let high = b.ireduce(high, TypeId::I64);
        let high = b.iadd(high, high);
        let sum = b.iadd(low, high);
        b.ret(&[sum]);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        let memory = ExecutableMemory::new(&code.function.code).unwrap();
        // SAFETY: 唯一间接目标是上面签名匹配的原生函数，输入为整数值。
        let function: unsafe extern "sysv64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { function() }, 66);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OneWord {
    value: i64,
}

extern "sysv64" fn native_small_aggregate(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    object: OneWord,
    tail: i64,
) -> i64 {
    object.value * 10 + tail
}

/// 8 字节整数对象只占一个 SysV 槽；第五个标量之后仍能完整占用最后一个寄存器。
/// 若错误地预留两个槽，整个对象会被推上栈，后续 tail 的位置也会改变。
#[test]
fn rust_caller_passes_small_aggregate_in_last_register() {
    let types = TypeContext::new();
    let object = types.borrow_mut().struct_anon(vec![TypeId::I64], false);
    let params = [
        (TypeId::I64, "a"),
        (TypeId::I64, "b"),
        (TypeId::I64, "c"),
        (TypeId::I64, "d"),
        (TypeId::I64, "e"),
        (object, "object"),
        (TypeId::I64, "tail"),
    ];
    let mut builder = FunctionBuilder::new("receive_small", types, sysv(&params, &[TypeId::I64]));
    let (_, args) = builder.create_entry_block();
    let slot = builder.alloca(object, 1);
    builder.store(args[5], slot);
    let value = builder.load(slot, TypeId::I64);
    let ten = builder.constant(10i64);
    let product = builder.imul(value, ten);
    let result = builder.iadd(product, args[6]);
    builder.ret(&[result]);
    let memory = compile(builder);
    // SAFETY: repr(C) 对象布局和 SysV 签名与 IR 一致，代码内存覆盖整个调用。
    let function: unsafe extern "sysv64" fn(i64, i64, i64, i64, i64, OneWord, i64) -> i64 =
        unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(
        unsafe { function(1, 2, 3, 4, 5, OneWord { value: 23 }, 7) },
        237
    );
}

#[test]
fn forge_caller_passes_small_aggregate_in_last_register() {
    let types = TypeContext::new();
    let object = types.borrow_mut().struct_anon(vec![TypeId::I64], false);
    let mut builder = FunctionBuilder::new("send_small", types, sysv(&[], &[TypeId::I64]));
    builder.create_entry_block();
    let mut args: Vec<_> = (1..=5).map(|n| builder.constant(n as i64)).collect();
    args.push(load_aggregate(&mut builder, object, &[23]));
    args.push(builder.constant(7i64));
    let address = builder.constant(native_small_aggregate as *const () as usize as u64);
    let target = builder.inttoptr(address, TypeId::PTR);
    let result = builder.call_indirect(target, &args, &[TypeId::I64])[0];
    builder.ret(&[result]);
    let memory = compile(builder);
    // SAFETY: 目标是独立 Rust 编译器生成的 SysV 函数，对象在调用前已完整初始化。
    let function: unsafe extern "sysv64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function() }, 237);
}

fn load_aggregate(builder: &mut FunctionBuilder, ty: TypeId, values: &[i64]) -> forge_ir::Value {
    let slot = builder.alloca(ty, 1);
    for (index, &value) in values.iter().enumerate() {
        let index = builder.constant(index as i64);
        let address = builder.gep(slot, &[index], TypeId::I64);
        let value = builder.constant(value);
        builder.store(value, address);
    }
    builder.load(slot, ty)
}

#[test]
fn rust_caller_observes_distinct_stack_aggregate_offsets() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let params = [
        (TypeId::I64, "a"),
        (TypeId::I64, "b"),
        (TypeId::I64, "c"),
        (TypeId::I64, "d"),
        (TypeId::I64, "e"),
        (TypeId::I64, "f"),
        (TypeId::I64, "stack"),
        (triple, "first"),
        (triple, "second"),
    ];
    let mut builder = FunctionBuilder::new("receive", types, sysv(&params, &[TypeId::I64]));
    let (_, args) = builder.create_entry_block();
    let first = builder.extract_value(args[7], 0);
    let second = builder.extract_value(args[8], 2);
    let ten = builder.constant(10i64);
    let hundred = builder.constant(100i64);
    let first = builder.imul(first, ten);
    let second = builder.imul(second, hundred);
    let result = builder.iadd(args[6], first);
    let result = builder.iadd(result, second);
    builder.ret(&[result]);
    let memory = compile(builder);
    // SAFETY: Rust 生成 SysV 的完整调用序列；IR 只读两个按值聚合的已初始化字段。
    // 函数签名、repr(C) 布局与代码一致，执行期间 memory 保持存活。
    let function: unsafe extern "sysv64" fn(
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        Triple,
        Triple,
    ) -> i64 = unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(
        unsafe {
            function(
                1,
                2,
                3,
                4,
                5,
                6,
                7,
                Triple {
                    a: 11,
                    b: 12,
                    c: 13,
                },
                Triple {
                    a: 31,
                    b: 32,
                    c: 33,
                },
            )
        },
        3417
    );
}

#[test]
fn forge_caller_passes_two_stack_aggregates_to_rust() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let mut builder = FunctionBuilder::new("send", types, sysv(&[], &[TypeId::I64]));
    builder.create_entry_block();
    let mut args: Vec<_> = (1..=7)
        .map(|value| builder.constant(value as i64))
        .collect();
    args.push(load_aggregate(&mut builder, triple, &[11, 12, 13]));
    args.push(load_aggregate(&mut builder, triple, &[31, 32, 33]));
    let address = builder.constant(native_stack_aggregates as *const () as usize as u64);
    let target = builder.inttoptr(address, TypeId::PTR);
    let result = builder.call_indirect(target, &args, &[TypeId::I64])[0];
    builder.ret(&[result]);
    let memory = compile(builder);
    // SAFETY: 间接目标是上面的原生 SysV 函数，所有按值数据已初始化且布局匹配。
    let function: unsafe extern "sysv64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function() }, 3417);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pair {
    a: i64,
    b: i64,
}

extern "sysv64" fn native_repeated_pair(
    first: Pair,
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    last: Pair,
) -> i64 {
    first.a + a + b + c + d + last.b * 100
}

#[test]
fn repeated_value_keeps_register_and_stack_argument_occurrences() {
    let types = TypeContext::new();
    let pair = types.borrow_mut().struct_anon(vec![TypeId::I64; 2], false);
    let mut builder = FunctionBuilder::new("repeat", types, sysv(&[], &[TypeId::I64]));
    builder.create_entry_block();
    let value = load_aggregate(&mut builder, pair, &[11, 12]);
    let mut args = vec![value];
    args.extend((1..=4).map(|n| builder.constant(n as i64)));
    args.push(value);
    let address = builder.constant(native_repeated_pair as *const () as usize as u64);
    let target = builder.inttoptr(address, TypeId::PTR);
    let result = builder.call_indirect(target, &args, &[TypeId::I64])[0];
    builder.ret(&[result]);
    let memory = compile(builder);
    // SAFETY: 同一个初始化的 Pair 同时传到首部寄存器和末尾栈位置，Rust 被调者
    // 独立实现 SysV 收参。生成函数和原生函数都按此显式约定调用。
    let function: unsafe extern "sysv64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function() }, 1221);
}

extern "win64" fn native_make_triple(input: Triple, delta: i64) -> Triple {
    Triple {
        a: input.a + delta,
        b: input.b + delta,
        c: input.c + delta,
    }
}

extern "win64" fn native_make_triple_from_float(value: f64) -> Triple {
    let value = value as i64;
    Triple {
        a: value,
        b: value + 1,
        c: value + 2,
    }
}

#[test]
fn implicit_sret_reserves_the_win64_float_argument_position() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let signature = FunctionSignature::new(&[], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut builder = FunctionBuilder::new("float_sret_call", types, signature);
    builder.create_entry_block();
    let value = builder.constant(71f64);
    let address = builder.constant(native_make_triple_from_float as *const () as usize as u64);
    let target = builder.inttoptr(address, TypeId::PTR);
    let result = builder.call_indirect(target, &[value], &[triple])[0];
    let field = builder.extract_value(result, 2);
    builder.ret(&[field]);
    let memory = compile(builder);
    // SAFETY: Rust 被调者按 Win64 在 RCX 接收输出地址、在 XMM1 接收 f64。
    // 它完整初始化 Triple，生成代码只读取第三字段；两个代码所有者覆盖调用期。
    let function: unsafe extern "win64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function() }, 73);
}

#[test]
fn indirect_sret_keeps_target_and_original_argument_positions() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let signature = FunctionSignature::new(&[], &[TypeId::I64])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut builder = FunctionBuilder::new("sret_call", types, signature);
    builder.create_entry_block();
    let input = load_aggregate(&mut builder, triple, &[11, 12, 13]);
    let delta = builder.constant(20i64);
    let address = builder.constant(native_make_triple as *const () as usize as u64);
    let target = builder.inttoptr(address, TypeId::PTR);
    let result = builder.call_indirect(target, &[input, delta], &[triple])[0];
    let field = builder.extract_value(result, 2);
    builder.ret(&[field]);
    let memory = compile(builder);
    // SAFETY: Rust 被调者以显式 Win64 ABI 接收 by-ref 聚合及 sret；输入全部初始化，
    // 输出由原生函数完整写入。生成代码只读取第三字段，所有代码在调用期间存活。
    let function: unsafe extern "win64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
    assert_eq!(unsafe { function() }, 33);
}

#[test]
fn explicit_sret_receives_the_buffer_address() {
    let types = TypeContext::new();
    let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
    let signature = FunctionSignature::new(&[(TypeId::PTR, "out")], &[])
        .with_calling_convention(CallConvId::builtin(ConvName::Win64));
    let mut builder = FunctionBuilder::new("write_out", types, signature);
    let (_, args) = builder.create_entry_block();
    let value = builder.constant(73i64);
    builder.store(value, args[0]);
    builder.ret(&[]);
    let mut function = builder.finish().unwrap();
    function.param_attrs = vec![forge_ir::ParamAttributes {
        sret: Some(triple),
        ..Default::default()
    }];
    let forge_codegen::CompiledArtifact {
        function: code,
        signature,
        ..
    } = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .compile(&function)
        .unwrap();
    // 先钉住“参数是缓冲地址”的契约。旧 Indirect 计划会在入口解引用未初始化的输出，
    // 因此在执行前拒绝该计划，不能靠一次崩溃作为这个回归的成功判据。
    assert!(matches!(
        signature.entry_plan.args[0].place,
        forge_abi::Placement::Reg {
            purpose: forge_abi::Purpose::StructReturn,
            ..
        }
    ));
    let memory = ExecutableMemory::new(&code.code).unwrap();
    let mut output = Triple { a: 0, b: 0, c: 0 };
    // SAFETY: 生成函数接收 Win64 RCX 中的有效输出地址，仅写第一个 i64 字段。
    // 此处测试显式输出指针签名，不将它解释为 Rust 按值聚合返回。
    let function: unsafe extern "win64" fn(*mut Triple) = unsafe { memory.get_fn(0) }.unwrap();
    unsafe { function(&mut output) };
    assert_eq!((output.a, output.b, output.c), (73, 0, 0));
}

extern "win64" fn native_stack_pointers(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    prefix: i64,
    first: Triple,
    tail: i64,
    second: Triple,
) -> i64 {
    prefix + first.b * 10 + tail * 100 + second.c * 1000
}

/// 两个对象的指针均在寄存器耗尽之后，且与普通栈参数交错。
/// Rust 调用者和被调者独立决定栈位置，不能靠两侧共享同一错误计划通过。
#[test]
fn indirect_pointers_on_stack_interoperate_in_both_directions() {
    for options in [
        forge_codegen::CompileOptions::off(),
        forge_codegen::CompileOptions::default(),
    ] {
        let types = TypeContext::new();
        let triple = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
        let params = [
            (TypeId::I64, "a"),
            (TypeId::I64, "b"),
            (TypeId::I64, "c"),
            (TypeId::I64, "d"),
            (TypeId::I64, "prefix"),
            (triple, "first"),
            (TypeId::I64, "tail"),
            (triple, "second"),
        ];
        let sig = FunctionSignature::new(&params, &[TypeId::I64])
            .with_calling_convention(CallConvId::builtin(ConvName::Win64));
        let mut b = FunctionBuilder::new("receive_stack_pointers", types.clone(), sig);
        let (_, p) = b.create_entry_block();
        let first = b.extract_value(p[5], 1);
        let second = b.extract_value(p[7], 2);
        let ten = b.constant(10i64);
        let hundred = b.constant(100i64);
        let thousand = b.constant(1000i64);
        let first = b.imul(first, ten);
        let tail = b.imul(p[6], hundred);
        let second = b.imul(second, thousand);
        let sum = b.iadd(p[4], first);
        let sum = b.iadd(sum, tail);
        let sum = b.iadd(sum, second);
        b.ret(&[sum]);
        let session =
            CompileSession::new(forge_codegen::x86::TargetMachine::new()).with_options(options);
        let code = session.compile(&b.finish().unwrap()).unwrap().function;
        let memory = ExecutableMemory::new(&code.code).unwrap();
        let first = Triple {
            a: 11,
            b: 12,
            c: 13,
        };
        let second = Triple {
            a: 21,
            b: 22,
            c: 23,
        };
        // SAFETY: 显式 Win64 签名；Rust 完整初始化两份 repr(C) 对象，代码内存覆盖调用期。
        let f: unsafe extern "win64" fn(i64, i64, i64, i64, i64, Triple, i64, Triple) -> i64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { f(1, 2, 3, 4, 5, first, 7, second) }, 23825);

        let sig = FunctionSignature::new(&[], &[TypeId::I64])
            .with_calling_convention(CallConvId::builtin(ConvName::Win64));
        let mut b = FunctionBuilder::new("send_stack_pointers", types, sig);
        b.create_entry_block();
        let mut args: Vec<_> = (1..=5).map(|n| b.constant(n as i64)).collect();
        args.push(load_aggregate(&mut b, triple, &[11, 12, 13]));
        args.push(b.constant(7i64));
        args.push(load_aggregate(&mut b, triple, &[21, 22, 23]));
        let address = b.constant(native_stack_pointers as *const () as usize as u64);
        let target = b.inttoptr(address, TypeId::PTR);
        let result = b.call_indirect(target, &args, &[TypeId::I64])[0];
        b.ret(&[result]);
        let code = session.compile(&b.finish().unwrap()).unwrap().function;
        let memory = ExecutableMemory::new(&code.code).unwrap();
        // SAFETY: 生成代码按 Win64 调用上面的独立 Rust 被调者，所有对象已完整初始化。
        let f: unsafe extern "win64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { f() }, 23825);
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct AlignedTriple {
    a: i64,
    b: i64,
    c: i64,
}

extern "sysv64" fn native_aligned_stack_object(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    prefix: i64,
    object: AlignedTriple,
    tail: i64,
) -> i64 {
    prefix + object.c * 10 + tail * 100
}

#[test]
fn stack_object_alignment_gap_is_preserved_at_call() {
    for options in [
        forge_codegen::CompileOptions::off(),
        forge_codegen::CompileOptions::default(),
    ] {
        let types = TypeContext::new();
        // 此处只需与外部对象有相同的字节布局：32 字节、16 字节对齐，整块落栈。
        // 内部字段类型不用于 SysV eightbyte 分类（对象超过 16 字节）。
        let object = types
            .borrow_mut()
            .struct_anon(vec![TypeId::I128, TypeId::I64], false);
        assert_eq!(types.borrow().size_bytes(object), 32);
        assert_eq!(types.borrow().alignment(object), 16);
        let mut b = FunctionBuilder::new("aligned_stack_call", types, sysv(&[], &[TypeId::I64]));
        b.create_entry_block();
        let mut args: Vec<_> = (1..=7).map(|n| b.constant(n as i64)).collect();
        args.push(load_aggregate(&mut b, object, &[11, 12, 13, 0]));
        args.push(b.constant(9i64));
        let address = b.constant(native_aligned_stack_object as *const () as usize as u64);
        let target = b.inttoptr(address, TypeId::PTR);
        let result = b.call_indirect(target, &args, &[TypeId::I64])[0];
        b.ret(&[result]);
        let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap()
            .function;
        let memory = ExecutableMemory::new(&code.code).unwrap();
        // SAFETY: 外部函数按 SysV 从对齐的栈对象读取字段；包括尾部填充在内均已初始化。
        let f: unsafe extern "sysv64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { f() }, 1037);
    }
}

extern "win64" fn native_stack_vector_pointer(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    vector: *const f32,
    tail: i64,
) -> i64 {
    // SAFETY: 测试的调用契约提供八个已初始化 f32；只读取最后一个元素。
    (unsafe { *vector.add(7) as i64 }) + tail
}

/// 宽向量的间接参数与聚合共享指针物化；独立指针签名隔离向量分类的影响。
#[test]
fn wide_vector_pointer_on_stack_uses_the_materialized_boundary() {
    forge_test_model::report_test(
        "wide_vector_pointer_on_stack_uses_the_materialized_boundary",
        || {
            if !std::is_x86_feature_detected!("avx") {
                return forge_test_model::Outcome::Unsupported {
                    reason: "宿主 CPU 或 OS 状态不提供 AVX".into(),
                };
            }
            for options in [
                forge_codegen::CompileOptions::off(),
                forge_codegen::CompileOptions::default(),
            ] {
                let types = TypeContext::new();
                let vector = types.vector_ty(TypeId::F32, 8);
                let params = [
                    (TypeId::I64, "a"),
                    (TypeId::I64, "b"),
                    (TypeId::I64, "c"),
                    (TypeId::I64, "d"),
                    (vector, "vector"),
                    (TypeId::I64, "tail"),
                ];
                let sig = FunctionSignature::new(&params, &[TypeId::I64])
                    .with_calling_convention(CallConvId::builtin(ConvName::Win64));
                let mut b = FunctionBuilder::new("receive_stack_vector", types.clone(), sig);
                let (_, p) = b.create_entry_block();
                let index = b.constant(7i32);
                let lane = b.vextract(p[4], index);
                let value = b.fptosi(lane, TypeId::I64);
                let result = b.iadd(value, p[5]);
                b.ret(&[result]);
                let session = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                    .with_options(options);
                let code = session.compile(&b.finish().unwrap()).unwrap().function;
                let memory = ExecutableMemory::new(&code.code).unwrap();
                let values = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 89.0];
                // SAFETY: 此边界按 Win64 将向量表示为只读指针；数组大小、元素类型及存活期满足该契约。
                let f: unsafe extern "win64" fn(i64, i64, i64, i64, *const f32, i64) -> i64 =
                    unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(unsafe { f(1, 2, 3, 4, values.as_ptr(), 7) }, 96);

                let sig = FunctionSignature::new(&[], &[TypeId::I64])
                    .with_calling_convention(CallConvId::builtin(ConvName::Win64));
                let mut b = FunctionBuilder::new("send_stack_vector", types, sig);
                b.create_entry_block();
                let mut args: Vec<_> = (1..=4).map(|n| b.constant(n as i64)).collect();
                args.push(b.const_vector(values.to_vec()));
                args.push(b.constant(7i64));
                let address = b.constant(native_stack_vector_pointer as *const () as usize as u64);
                let target = b.inttoptr(address, TypeId::PTR);
                let result = b.call_indirect(target, &args, &[TypeId::I64])[0];
                b.ret(&[result]);
                let code = session.compile(&b.finish().unwrap()).unwrap().function;
                let memory = ExecutableMemory::new(&code.code).unwrap();
                // SAFETY: 被调者仅在调用期间读取完整初始化的向量副本，双方的间接指针契约一致。
                let f: unsafe extern "win64" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
                assert_eq!(unsafe { f() }, 96);
            }
            forge_test_model::Outcome::Executed
        },
    );
}
