//! 同进程调用真实插件编译入口，检查传输后的规则确实驱动机器码；无需动态库。
use forge_abi::{AbiHooks, AbiRegistry, binding::FrontendAbi, builtin};
use forge_codegen::plugin_abi::{compile, decode_compiled, decode_request, encode_request};
use forge_codegen::{
    CancellationToken, CompileContext, CompileInput, CompileOptions, CompileSession,
    ErasedCompiler, FunctionRequest, MachineCompiler, x86,
};
use forge_ir::{FuncRef, Module};
use std::sync::Arc;

fn registry(swapped: bool) -> AbiRegistry {
    let reference = builtin::registry().unwrap();
    let mut registry = AbiRegistry::new();
    let mut rules = reference.rules("sysv64").unwrap().clone();
    rules.name = "request-parent".into();
    rules.aliases.clear();
    rules.shadow_bytes = 32;
    rules.variadic_stack_only = true;
    registry.insert_rules(rules).unwrap();
    // 子声明必须能关闭父约定的栈前缀和仅栈变参策略；插件只能收到展开后的值。
    registry
        .insert_rules_toml(
            r#"
name = 'request-private'
revision = 'private-abi-2026.11'
parent = 'request-parent'
shadow_bytes = 0
variadic_stack_only = false
"#,
        )
        .unwrap();
    assert_eq!(registry.rules("request-private").unwrap().shadow_bytes, 0);
    assert!(
        !registry
            .rules("request-private")
            .unwrap()
            .variadic_stack_only
    );
    let mut binding = reference.binding("x86_64", "sysv64").unwrap().clone();
    binding.conv = "request-private".into();
    binding.frontend = vec![FrontendAbi {
        frontend: "forge-ir".into(),
        abi: "c".into(),
        targets: vec!["custom-vendor-system-abi-revision".into()],
    }];
    if swapped {
        binding.pools.get_mut("int").unwrap().swap(0, 1);
    }
    // 私有后端可描述超过宿主整数载体的对象位域；插件快照必须完整保留。
    binding.link.entry("elf".into()).or_default().insert(
        "external.wide".into(),
        forge_abi_model::LinkEncoding::Native {
            rtype: 127,
            clear_bits: vec![forge_abi_model::LinkBitRange {
                start: 253,
                width: 11,
            }],
        },
    );
    registry.insert_binding(binding).unwrap();
    registry
}

fn module() -> Module {
    let mut source = forge_ir_llvm_parser::parse_module(
        "define i64 @difference(i64 %a, i64 %b) { entry: %r = sub i64 %a, %b ret i64 %r }",
    )
    .unwrap();
    source.set_target_triple("custom-vendor-system-abi-revision");
    source
}

#[test]
fn plugin_compiles_with_exact_request_snapshot_and_does_not_publish_it() {
    let source = module();
    let options = CompileOptions::off();
    let mut bytes = Vec::new();
    for swapped in [false, true, false] {
        let abi = registry(swapped);
        let frame = encode_request(&source, FuncRef::new(0), &options, &abi).unwrap();
        let received = decode_request(&frame).unwrap();
        assert_eq!(
            received.abi.binding("x86_64", "request-private"),
            abi.binding("x86_64", "request-private"),
        );
        let remote = decode_compiled(
            compile(x86::TargetMachine::new(), &frame, CancellationToken::new())
                .unwrap()
                .bytes(),
        )
        .unwrap();
        // 同一份目标与私有 ABI 也必须穿过进程内类型擦除边界，不能重建默认上下文。
        let erased: Arc<dyn ErasedCompiler> =
            Arc::new(MachineCompiler::new(Arc::new(x86::TargetMachine::new())));
        let result = erased
            .compile(&FunctionRequest {
                input: CompileInput::Module {
                    module: &source,
                    entry: FuncRef::new(0),
                },
                options: &options,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default(),
            })
            .unwrap();
        assert_eq!(result.function.code, remote.function.code);
        let context = CompileContext::new(Arc::new(x86::TargetMachine::new()), options.clone())
            .with_abi_registry(Arc::new(abi));
        let local = CompileSession::from_context(Arc::new(context))
            .compile_module(&source)
            .unwrap();
        assert_eq!(
            remote.function.code,
            local.function("difference").unwrap().code
        );
        // 逐字段比较，不以同名约定或重新规划的近似结果替代服务端实际产物。
        assert_eq!(&remote.signature, local.signature("difference").unwrap());
        assert_eq!(remote.signature, result.signature);
        #[cfg(target_arch = "x86_64")]
        {
            assert!(remote.function.relocations.is_empty());
            let memory =
                forge_isa_runtime::mem::ExecutableMemory::new(&remote.function.code).unwrap();
            // SAFETY: 函数只做整数减法且无外部引用；独立 Rust 调用者显式使用
            // SysV64。交换绑定后须得到反向结果，不能仅比较两个共用 planner 的输出。
            let function: unsafe extern "sysv64" fn(i64, i64) -> i64 =
                unsafe { memory.get_fn(0).unwrap() };
            assert_eq!(unsafe { function(71, 22) }, if swapped { -49 } else { 49 });
        }
        bytes.push(remote.function.code);
        assert!(
            forge_codegen::pipeline::conv_registry::registry()
                .read()
                .unwrap()
                .rules("request-private")
                .is_none()
        );
    }
    assert_ne!(
        bytes[0], bytes[1],
        "参数位置更改必须影响代码，不能只传输无读者字段"
    );
    assert_eq!(bytes[0], bytes[2], "后一个请求不能污染前一个规则快照");
}

#[test]
fn missing_rules_and_rust_hooks_fail_without_plugin_default_fallback() {
    let source = module();
    let options = CompileOptions::off();
    let frame = encode_request(&source, FuncRef::new(0), &options, &AbiRegistry::new()).unwrap();
    assert!(decode_request(&frame).unwrap().abi.conv_names().is_empty());
    assert!(compile(x86::TargetMachine::new(), &frame, CancellationToken::new()).is_err());
    struct Hook;
    impl AbiHooks for Hook {}
    let mut abi = registry(false);
    abi.insert_hooks("request-private", Arc::new(Hook));
    let error = encode_request(&source, FuncRef::new(0), &options, &abi).unwrap_err();
    assert!(error.contains("cannot transfer Rust hooks"), "{error}");
}

#[test]
fn request_frame_preserves_narrow_layouts_and_rejects_bad_snapshot_version() {
    let options = CompileOptions::off();
    let abi = registry(false);
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
            let mut source = module();
            let mut layout = source.data_layout();
            layout.pointer_layout.insert(0, (bytes, bytes));
            layout.endianness = endian;
            source.set_data_layout(layout.clone());
            let frame = encode_request(&source, FuncRef::new(0), &options, &abi).unwrap();
            let request = decode_request(&frame).unwrap();
            assert_eq!(
                request
                    .abi
                    .rules("request-private")
                    .unwrap()
                    .revision
                    .as_ref()
                    .unwrap()
                    .as_str(),
                "private-abi-2026.11"
            );
            assert_eq!(request.module.data_layout(), layout);
            assert_eq!(request.module.target_triple, source.target_triple);
            assert_eq!(
                request.abi.encode_snapshot().unwrap(),
                abi.encode_snapshot().unwrap()
            );
        }
    }
    let mut frame = encode_request(&module(), FuncRef::new(0), &options, &abi).unwrap();
    let snapshot = abi.encode_snapshot().unwrap();
    let prefix = "version = ";
    let header = snapshot
        .lines()
        .find(|line| line.starts_with(prefix))
        .unwrap();
    let version: u32 = header.strip_prefix(prefix).unwrap().parse().unwrap();
    let offset = frame
        .windows(header.len())
        .position(|bytes| bytes == header.as_bytes())
        .unwrap();
    // 有效的旧版本也必须拒绝，不能重新按接收方的预置表解释同名形状。
    for old in 0..version {
        // 从实际导出快照取得版本，不固定当前修订号或十进制位数。填空格保持 blob 长度。
        let value = old.to_string();
        let field = &mut frame[offset + prefix.len()..offset + header.len()];
        field.fill(b' ');
        field[..value.len()].copy_from_slice(value.as_bytes());
        assert!(
            decode_request(&frame)
                .err()
                .unwrap()
                .contains("snapshot version")
        );
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn plugin_executes_variadic_reader_after_preset_is_frozen() {
    use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut b = FunctionBuilder::new(
            "frozen_va",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "fixed"); 6], &[TypeId::I64])
                .with_calling_convention(CallConvId::named("sysv64"))
                .with_variadic(true),
        );
        b.create_entry_block();
        let ap = b.va_start();
        let first = b.va_arg(ap, TypeId::I64);
        let second = b.va_arg(ap, TypeId::I64);
        let sum = b.iadd(first, second);
        b.ret(&[sum]);
        let function = b.finish().unwrap();
        let abi = builtin::registry().unwrap();
        let frame =
            forge_codegen::plugin_abi::encode_function_request(&function, None, &options, &abi)
                .unwrap();
        let decoded = decode_request(&frame).unwrap();
        assert!(matches!(
            decoded.abi.rules("sysv64").unwrap().hidden.va_list,
            Some(forge_abi::rules::VaListDecl::Shape(_)),
        ));
        let remote = decode_compiled(
            compile(x86::TargetMachine::new(), &frame, CancellationToken::new())
                .unwrap()
                .bytes(),
        )
        .unwrap();
        let memory = forge_isa_runtime::ExecutableMemory::new(&remote.function.code).unwrap();
        // SAFETY: 独立 Rust 调用者占满六个整数参数寄存器，随后两个整数按 SysV 放栈。
        // 插件需从传入的完整形状生成 va_start/va_arg，代码和栈参数均在调用期有效。
        let call: unsafe extern "sysv64" fn(u64, u64, u64, u64, u64, u64, ...) -> u64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { call(0, 1, 2, 3, 4, 5, 71u64, 22u64) }, 93);
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn linear_hfa_reader_executes_after_snapshot_transfer() {
    use forge_abi::rules::VaListDecl;
    use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext, TypeId};

    // 命名参数按真正的 SysV64 传入；只有手工构造的匿名区采用受测线性形状。
    // 不使用 Forge 调用侧构造参数区，否则两端犯同一布局错误也可能通过。
    let mut abi = builtin::registry().unwrap();
    let mut rules = abi.rules("sysv64").unwrap().clone();
    rules.hidden.va_list = Some(VaListDecl::Preset("darwin_arm64_stack".into()));
    abi.insert_rules(rules).unwrap();
    let types = TypeContext::new();
    let hfa = types.borrow_mut().struct_anon(vec![TypeId::F64; 4], false);
    let big = types.borrow_mut().struct_anon(vec![TypeId::I64; 4], false);
    let sig = FunctionSignature::new(&[(TypeId::PTR, "ap"), (TypeId::PTR, "out")], &[TypeId::I64])
        .with_calling_convention(CallConvId::named("sysv64"))
        .with_variadic(true);
    let mut b = FunctionBuilder::new("copy_varargs", types, sig);
    let (_, args) = b.create_entry_block();
    for (base, ty) in [(0, hfa), (4, big)] {
        let value = b.va_arg(args[0], ty);
        for i in 0..4 {
            let field = b.extract_value(value, i);
            let bits = if ty == hfa {
                b.bitcast(field, TypeId::I64)
            } else {
                field
            };
            let index = b.constant(i64::from(base + i));
            let dest = b.gep(args[1], &[index], TypeId::I64);
            b.store(bits, dest);
        }
    }
    let tail = b.va_arg(args[0], TypeId::I64);
    b.ret(&[tail]);
    let f = b.finish().unwrap();
    #[repr(C, align(16))]
    struct Area {
        inline: [u64; 4],
        indirect: *const [u64; 4],
        tail: u64,
    }
    let object = [0x1234_5678_9abc_def0, 91, 0xabab, u64::MAX];
    let decoy = [7u64, 13, 19, 23];
    let area = Area {
        // 前两个槽也能安全解引用：若读取侧误选间接载体，应读到错误值而非依赖崩溃。
        inline: [
            object.as_ptr() as u64,
            decoy.as_ptr() as u64,
            (-0.0f64).to_bits(),
            17.25f64.to_bits(),
        ],
        indirect: &object,
        tail: 0xdad0_89ab_7654_3210,
    };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let frame =
            forge_codegen::plugin_abi::encode_function_request(&f, None, &options, &abi).unwrap();
        let compiled = decode_compiled(
            compile(x86::TargetMachine::new(), &frame, CancellationToken::new())
                .unwrap()
                .bytes(),
        )
        .unwrap();
        assert!(compiled.function.relocations.is_empty());
        let memory = forge_isa_runtime::ExecutableMemory::new(&compiled.function.code).unwrap();
        let start = std::ptr::from_ref(&area).cast::<u8>();
        let mut cursor = start;
        let mut out = [0xdead_beef; 10];
        // SAFETY: 两个 SysV 指针参数均指向存活对象；写回槽有八个元素，两侧留哨兵。
        let call: unsafe extern "sysv64" fn(*mut *const u8, *mut u64, ...) -> u64 =
            unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(
            unsafe { call(&mut cursor, out[1..].as_mut_ptr()) },
            area.tail
        );
        assert_eq!(&out[1..5], &area.inline);
        assert_eq!(&out[5..9], &object);
        assert_eq!((out[0], out[9]), (0xdead_beef, 0xdead_beef));
        assert_eq!(
            cursor,
            std::ptr::from_ref(&area.tail).wrapping_add(1).cast()
        );
    }
}
