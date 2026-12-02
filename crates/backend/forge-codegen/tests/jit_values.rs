//! 绑定只证明签名；执行和无生命周期的指针导出必须由调用点承担安全契约。
//! 独立套件完整遍历发行清单，客体运行同一程序时不依赖库测试的宿主筛选。
#![cfg(feature = "jit")]

use forge_codegen::TargetMachine;
use forge_codegen::jit::{JitBindError, JitLoader, JitValue, VariadicTermination};
use forge_ir::{FunctionSignature, TypeId};

#[path = "common/compile_context.rs"]
pub mod compile_context;

include!("common/machine_contracts.rs");

fn jit_with_add<M: TargetMachine>(machine: M) -> JitLoader<M> {
    let mut jit = JitLoader::from_context(compile_context::context(machine));
    let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
    jit.add_function("add", &sig, |b| {
        let (_, p) = b.create_entry_block();
        let sum = b.iadd(p[0], p[1]);
        b.ret(&[sum]);
    })
    .expect("add");
    jit
}

fn check_binding_checks_and_calls<M: TargetMachine>(machine: M) -> bool {
    let jit = jit_with_add(machine);
    let f = jit.bind::<extern "C" fn(i64, i64) -> i64>("add").unwrap();
    assert!(jit.get_ptr("add").is_some());
    assert!(jit.function("add").is_some());
    let native = f.is_host_compatible();
    if native {
        // SAFETY: 后端独立确认宿主ABI；IR只进行整数求和，装载器在调用期存活。
        assert_eq!(unsafe { f.call(2, 3) }, 5);
    }
    native
}

fn check_wrong_arity_is_rejected<M: TargetMachine>(machine: M) -> bool {
    let jit = jit_with_add(machine);
    let err = jit.bind::<extern "C" fn(i64) -> i64>("add").unwrap_err();
    assert!(matches!(err, JitBindError::ParamCount { .. }));
    false
}

fn check_wrong_return_is_rejected<M: TargetMachine>(machine: M) -> bool {
    let jit = jit_with_add(machine);
    let err = jit
        .bind::<extern "C" fn(i64, i64) -> f64>("add")
        .unwrap_err();
    assert!(matches!(err, JitBindError::ReturnMismatch { .. }));
    false
}

fn check_equal_width_float_formats_are_distinct_binding_contracts<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = compile_context::context(machine);
    let mut module = forge_ir::Module::new();
    module.set_data_layout(context.module_sigs().unwrap().data_layout().clone());
    let mut jit = JitLoader::from_context(context);
    let custom = module
        .types
        .float_ty_fmt(forge_ir::ir::types::FloatFmt::new(7, 24));
    let sig = FunctionSignature::new(&[(custom, "value")], &[custom]);
    let mut b = forge_ir::FunctionBuilder::new("custom_float", module.types.clone(), sig);
    let (_, p) = b.create_entry_block();
    b.ret(&[p[0]]);
    module.add_function(b.finish().unwrap());
    jit.compile_module(&module).unwrap();
    // 相同的位宽和物理落点不能证明语言浮点格式一致。
    assert!(matches!(
        jit.bind::<extern "C" fn(f32) -> f32>("custom_float"),
        Err(JitBindError::ParamType { .. })
    ));
    false
}

fn check_variadic_function_requires_a_variadic_signature<M: TargetMachine>(machine: M) -> bool {
    let mut jit = jit_with_add(machine);
    let sig = FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64]).with_variadic(true);
    jit.add_function("variadic", &sig, |b| {
        let (_, p) = b.create_entry_block();
        b.ret(&[p[0]]);
    })
    .unwrap();
    assert!(matches!(
        jit.bind::<extern "C" fn(i64) -> i64>("variadic"),
        Err(JitBindError::Variadic { .. })
    ));
    let f = jit
        .bind_variadic::<unsafe extern "C" fn(i64, ...) -> i64>("variadic")
        .unwrap();
    let native = f.is_host_compatible();
    if native {
        // SAFETY: 后端确认宿主变参ABI；只读取固定整数前缀，装载器仍存活。
        assert_eq!(unsafe { (f.raw())(7) }, 7);
    }
    native
}

fn check_pointer_and_integer_are_distinct_contracts<M: TargetMachine>(machine: M) -> bool {
    let jit = jit_with_add(machine);
    assert!(matches!(
        jit.bind::<extern "C" fn(*mut i64, i64) -> i64>("add"),
        Err(JitBindError::ParamType { .. })
    ));
    false
}

fn check_missing_function_is_a_lookup_error<M: TargetMachine>(machine: M) -> bool {
    let jit = jit_with_add(machine);
    assert!(matches!(
        jit.bind::<extern "C" fn() -> i64>("nope"),
        Err(JitBindError::Lookup(_))
    ));
    false
}

fn check_no_write_output_does_not_construct_or_drop_an_uninitialized_value<M: TargetMachine>(
    machine: M,
) -> bool {
    let mut jit = jit_with_add(machine);
    let sig = FunctionSignature::new(&[(TypeId::PTR, "out")], &[TypeId::I64]);
    jit.add_function("no_write", &sig, |b| {
        b.create_entry_block();
        let status = b.constant(0i64);
        b.ret(&[status]);
    })
    .unwrap();
    let f = jit.bind_out::<String, i64>("no_write").unwrap();
    let native = f.is_host_compatible();
    if native {
        // SAFETY: 已核对宿主ABI；callee不访问out，未初始化缓冲区不能assume_init。
        let (_out, status) = unsafe { f.call() };
        assert_eq!(status, 0);
    }
    native
}

fn check_a_pointer_carrier_does_not_prove_a_wide_integer_parameter_contract<M: TargetMachine>(
    machine: M,
) -> bool {
    let mut jit = jit_with_add(machine);
    let sig = FunctionSignature::new(&[(TypeId::I128, "wide")], &[TypeId::I64]);
    jit.add_function("wide", &sig, |b| {
        let (_, p) = b.create_entry_block();
        let low = b.ireduce(p[0], TypeId::I64);
        b.ret(&[low]);
    })
    .unwrap();
    assert!(jit.bind::<extern "C" fn(i128) -> i64>("wide").is_ok());
    // 源对象契约不随ABI的直接、分组或间接载体改变，不能冒充普通指针。
    assert!(
        jit.bind::<extern "C" fn(*const i128) -> i64>("wide")
            .is_err()
    );
    false
}

fn check_output_with_input_keeps_partial_noncopy_values_uninitialized<M: TargetMachine>(
    machine: M,
) -> bool {
    let mut jit = jit_with_add(machine);
    let sig = FunctionSignature::new(
        &[(TypeId::I64, "input"), (TypeId::PTR, "out")],
        &[TypeId::I64],
    );
    jit.add_function("partial_write", &sig, |builder| {
        let (_, parameters) = builder.create_entry_block();
        let byte = builder.ireduce(parameters[0], TypeId::I8);
        builder.store(byte, parameters[1]);
        builder.ret(&[parameters[0]]);
    })
    .unwrap();
    let function = jit
        .bind_out_with::<u64, String, u64>("partial_write")
        .unwrap();
    let native = function.is_host_compatible();
    if native {
        // SAFETY: 宿主ABI已核对；只写输出首字节，返回整数输入，没有构造String。
        // MaybeUninit持有部分输出，作用域结束也不得调用String析构器。
        let (output, status) = unsafe { function.call(0xabc5) };
        assert_eq!(status, 0xabc5);
        // SAFETY: 只读取callee已初始化的首字节，不接触其余未初始化部分。
        assert_eq!(unsafe { output.as_ptr().cast::<u8>().read() }, 0xc5);
    }
    native
}

fn check_raw_pointer_options_keep_none_and_some_null_distinct<M: TargetMachine>(
    machine: M,
) -> bool {
    use std::mem::{align_of, size_of};
    let mut value = 17u8;
    let pointer = std::ptr::addr_of_mut!(value);
    let mutable = [None, Some(std::ptr::null_mut()), Some(pointer)];
    let constant = [None, Some(std::ptr::null()), Some(pointer.cast_const())];
    assert_ne!(mutable[0], mutable[1]);
    assert_ne!(constant[0], constant[1]);
    assert_eq!(mutable[2], Some(pointer));
    assert_eq!(constant[2], Some(pointer.cast_const()));
    assert!(size_of::<Option<*const u8>>() > size_of::<*const u8>());
    assert!(size_of::<Option<*mut u8>>() > size_of::<*mut u8>());
    assert_eq!(
        size_of::<Option<std::ptr::NonNull<u8>>>(),
        size_of::<*const u8>()
    );
    let mut jit = jit_with_add(machine);
    let sig = FunctionSignature::new(&[(TypeId::PTR, "value")], &[TypeId::PTR]);
    jit.add_function("nullable", &sig, |builder| {
        let (_, parameters) = builder.create_entry_block();
        builder.ret(&[parameters[0]]);
    })
    .unwrap();
    let identity = jit
        .bind::<extern "C" fn(Option<std::ptr::NonNull<u8>>) -> Option<std::ptr::NonNull<u8>>>(
            "nullable",
        )
        .unwrap();
    let native = identity.is_host_compatible();
    if native {
        for input in [None, std::ptr::NonNull::new(pointer)] {
            // SAFETY: 已核对宿主ABI；只返回相同指针，不解引用，输入是合法存活地址。
            assert_eq!(unsafe { identity.call(input) }, input);
        }
    }
    eprintln!(
        "pointer option layout: const={}/{}, mut={}/{}, pointer={}/{}",
        size_of::<Option<*const u8>>(),
        align_of::<Option<*const u8>>(),
        size_of::<Option<*mut u8>>(),
        align_of::<Option<*mut u8>>(),
        size_of::<*const u8>(),
        align_of::<*const u8>(),
    );
    // ABI 映射拒绝由 E0277 文档负例检查，不使用非法指针或未定义的 Rust 值作探针。
    native
}

fn check_counted_variadic_index_refers_to_source_parameters_before_hidden_sret<M: TargetMachine>(
    machine: M,
) -> bool {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Pair {
        a: i64,
        b: i64,
    }
    unsafe impl JitValue for Pair {
        fn jit_type(
            target: &forge_codegen::TargetSpec,
        ) -> forge_codegen::pipeline::signature::JitType {
            use forge_codegen::pipeline::signature::JitType;
            // 聚合大小、字段对齐和尾部填充由目标布局查询，不套用宿主或固定八字节。
            let mut types = forge_ir::TypeStore::with_data_layout(target.data_layout().clone());
            let pair = types.struct_anon(vec![TypeId::I64; 2], false);
            let layout = types.layout(pair).unwrap();
            JitType::Struct {
                size: layout.size,
                align: layout.align,
                packed: false,
                fields: vec![JitType::Int { bits: 64 }; 2],
            }
        }
    }
    let mut jit = jit_with_add(machine);
    let mut module = forge_ir::Module::new();
    module.set_data_layout(jit.signature("add").unwrap().target.data_layout().clone());
    let ty = module
        .types
        .borrow_mut()
        .struct_anon(vec![TypeId::I64; 2], false);
    let sig = FunctionSignature::new(&[(TypeId::I64, "count")], &[ty]).with_variadic(true);
    let mut b = forge_ir::FunctionBuilder::new("counted_pair", module.types.clone(), sig);
    let (_, p) = b.create_entry_block();
    let slot = b.alloca(ty, 1);
    b.store(p[0], slot);
    let one = b.constant(1i64);
    let next = b.gep(slot, &[one], TypeId::I64);
    b.store(p[0], next);
    let value = b.load(slot, ty);
    b.ret(&[value]);
    module.add_function(b.finish().unwrap());
    jit.compile_module(&module).unwrap();
    jit.bind_variadic_with_termination::<unsafe extern "C" fn(i64, ...) -> Pair>(
        "counted_pair",
        VariadicTermination::Counted { param: 0 },
    )
    .unwrap();
    false
}

contract_test!(
    "jit-values",
    binding_checks_and_calls,
    check_binding_checks_and_calls
);
contract_test!(
    "jit-values",
    wrong_arity_is_rejected,
    check_wrong_arity_is_rejected
);
contract_test!(
    "jit-values",
    wrong_return_is_rejected,
    check_wrong_return_is_rejected
);
contract_test!(
    "jit-values",
    equal_width_float_formats_are_distinct_binding_contracts,
    check_equal_width_float_formats_are_distinct_binding_contracts
);
contract_test!(
    "jit-values",
    variadic_function_requires_a_variadic_signature,
    check_variadic_function_requires_a_variadic_signature
);
contract_test!(
    "jit-values",
    pointer_and_integer_are_distinct_contracts,
    check_pointer_and_integer_are_distinct_contracts
);
contract_test!(
    "jit-values",
    missing_function_is_a_lookup_error,
    check_missing_function_is_a_lookup_error
);
contract_test!(
    "jit-values",
    no_write_output_does_not_construct_or_drop_an_uninitialized_value,
    check_no_write_output_does_not_construct_or_drop_an_uninitialized_value
);
contract_test!(
    "jit-values",
    a_pointer_carrier_does_not_prove_a_wide_integer_parameter_contract,
    check_a_pointer_carrier_does_not_prove_a_wide_integer_parameter_contract
);
contract_test!(
    "jit-values",
    output_with_input_keeps_partial_noncopy_values_uninitialized,
    check_output_with_input_keeps_partial_noncopy_values_uninitialized
);
contract_test!(
    "jit-values",
    raw_pointer_options_keep_none_and_some_null_distinct,
    check_raw_pointer_options_keep_none_and_some_null_distinct
);
contract_test!(
    "jit-values",
    counted_variadic_index_refers_to_source_parameters_before_hidden_sret,
    check_counted_variadic_index_refers_to_source_parameters_before_hidden_sret
);
