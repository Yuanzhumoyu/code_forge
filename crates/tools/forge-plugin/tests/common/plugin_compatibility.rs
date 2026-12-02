//! 本机与真实客体共用完整插件调用契约，编译准备由各自驱动负责。
use forge_codegen::ir::{FuncRef, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_codegen::{CompileInput, CompileOptions, CompileResources, FunctionRequest};
use forge_isa_runtime::mem::ExecutableMemory;
use forge_plugin::PluginLoader;
use std::path::Path;

/// 完整执行134次调用；目标和ABI均取自实际运行环境。
pub fn verify(dll: &Path) {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    let plugin = unsafe { loader.load_plugin_into(dll, &registry) }.unwrap();
    let backend = registry.lookup("compatplugin").unwrap();
    let mut builder = FunctionBuilder::new(
        "sum",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    builder.create_entry_block();
    let mut sum = builder.constant(0i64);
    for n in 1..=8 {
        let value = builder.constant(n as i64);
        sum = builder.iadd(sum, value);
    }
    builder.ret(&[sum]);
    let function = builder.finish().unwrap();
    let target = forge_isa_runtime::machine::host::HostEnvironment::native_target();
    forge_codegen::arch::ensure_all();
    let native = forge_codegen::Registry::global()
        .backend_for_target(&target.to_string())
        .unwrap();
    assert_eq!(
        backend.isa(),
        native.isa(),
        "夹具必须使用发行清单选择的本机后端"
    );
    let identity = backend.isa().to_owned();
    let isa = identity.as_str();
    let mut executions = 0;
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone()
        .with_target(Some(target.to_string()), "forge-ir");
    let base_convention = abi.resolve_conv(isa, "c").unwrap();
    let base_convention = base_convention.as_str();
    let reference = native
        .compile(&FunctionRequest {
            input: CompileInput::Function {
                function: &function,
                target: Some(&target),
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &CompileResources::default(),
        })
        .unwrap();
    reference.validate().unwrap();
    assert_eq!(reference.signature.target.pointer_bits(), usize::BITS);
    let rules = abi.rules(base_convention).unwrap();
    let binding = abi.binding(isa, base_convention).unwrap();
    let registers = &binding.pools[&rules.int_pool];
    assert!(registers.len() >= 4, "本夹具需要两个独立的隐藏参数寄存器");
    let marked_address = registers[registers.len() - 2].clone();
    let marked_echo = registers[registers.len() - 1].clone();
    let mut sret_abi = abi.clone();
    let mut rules = sret_abi.rules(base_convention).unwrap().clone();
    rules.name = "compiler_sret".into();
    rules.aliases.clear();
    rules.hidden.sret = vec![forge_abi::SretRule {
        inreg: true,
        when: Default::default(),
        input: forge_abi::SretInput::Fixed(forge_abi::PoolSlot {
            pool: "marked_address".into(),
            slot: 0,
        }),
        echo: Some(forge_abi::PoolSlot {
            pool: "marked_echo".into(),
            slot: 0,
        }),
    }];
    sret_abi.insert_rules(rules).unwrap();
    let mut binding = sret_abi.binding(isa, base_convention).unwrap().clone();
    binding.conv = "compiler_sret".into();
    binding.frontend.clear();
    binding
        .pools
        .insert("marked_address".into(), vec![marked_address]);
    binding
        .pools
        .insert("marked_echo".into(), vec![marked_echo]);
    sret_abi.insert_binding(binding).unwrap();
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for position in 0..3 {
            let mut params = vec!["i64 %a", "i64 %b"];
            params.insert(position, "ptr sret([2 x i64]) inreg %out");
            let params = params.join(", ");
            let source = forge_codegen::ir::text::parse_module(&format!(
                r#"
define compiler_sret void @write_result({params}) {{
entry:
    %sum = add i64 %a, %b
    store i64 %sum, ptr %out
    %tail = getelementptr i64, ptr %out, i64 1
    %bits = xor i64 %a, %b
    store i64 %bits, ptr %tail
    ret void
}}
define {base_convention} void @invoke(ptr %callee, ptr %out, i64 %a, i64 %b) {{
entry:
    call compiler_sret void %callee({params})
    ret void
}}
"#
            ))
            .unwrap();
            let compile = |entry| {
                backend
                    .compile(&FunctionRequest {
                        input: CompileInput::Module {
                            module: &source,
                            entry: FuncRef::new(entry),
                        },
                        options: &options,
                        abi: &sret_abi,
                        resources: &CompileResources::default(),
                    })
                    .unwrap()
            };
            let callee = compile(0);
            let caller = compile(1);
            callee.validate().unwrap();
            caller.validate().unwrap();
            let plan = &callee.signature.original_entry_plan;
            assert_ne!(
                plan.hidden
                    .sret
                    .as_ref()
                    .and_then(forge_abi::PointerLoc::as_reg),
                plan.hidden.sret_echo.as_ref(),
                "输入与回显必须使用两个独立寄存器"
            );
            assert_eq!(
                plan.args[position].place.as_reg(),
                plan.hidden
                    .sret
                    .as_ref()
                    .and_then(forge_abi::PointerLoc::as_reg)
            );
            assert!(
                callee.function.relocations.is_empty() && caller.function.relocations.is_empty()
            );
            let callee_memory = ExecutableMemory::new(&callee.function.code).unwrap();
            let caller_memory = ExecutableMemory::new(&caller.function.code).unwrap();
            // SAFETY: 外层标量遵守目标 C ABI，远端产物与完整映射覆盖整个调用。
            let invoke: unsafe extern "C" fn(*const u8, *mut u64, u64, u64) =
                unsafe { caller_memory.get_fn(0).unwrap() };
            for (a, b) in [
                (0, 0),
                (17, 73),
                (u64::MAX, 1),
                (1 << 63, 0x1234_5678_9abc_def0),
            ] {
                let mut buffer = [12345u64; 4];
                unsafe { invoke(callee_memory.as_ptr(), buffer.as_mut_ptr().add(1), a, b) };
                executions += 1;
                assert_eq!(buffer, [12345, a.wrapping_add(b), a ^ b, 12345]);
            }
        }
    }
    // 同一独立构建库必须消费源码位置及栈上的隐藏地址，不能只验证第一个参数。
    for stack_only in [false, true] {
        let mut boundary_abi = abi.clone();
        let mut rules = boundary_abi.rules(base_convention).unwrap().clone();
        rules.name = "compiler_pointer_boundary".into();
        rules.aliases.clear();
        rules.hidden.sret[0].input = if stack_only {
            forge_abi::SretInput::Stack { align: Some(16) }
        } else {
            forge_abi::SretInput::SourceParameter {
                pool: rules.int_pool.clone(),
                start_align: Default::default(),
                on_exhaustion: Default::default(),
                fallback: Default::default(),
            }
        };
        let mut marked = rules.hidden.sret[0].clone();
        marked.inreg = true;
        rules.hidden.sret.push(marked);
        boundary_abi.insert_rules(rules).unwrap();
        let mut binding = boundary_abi.binding(isa, base_convention).unwrap().clone();
        binding.conv = "compiler_pointer_boundary".into();
        binding.frontend.clear();
        boundary_abi.insert_binding(binding).unwrap();
        for (level, options) in [
            ("off", CompileOptions::off()),
            (
                "O2",
                CompileOptions::speed(forge_opt::OptimizationLevel::O2),
            ),
        ] {
            let count = registers.len().checked_add(1).unwrap();
            let tail = count - 1;
            for position in [0, 1, count] {
                for inreg in [false, true] {
                    let attribute = if inreg { " inreg" } else { "" };
                    let mut formals = (0..count).map(|n| format!("i64 %p{n}")).collect::<Vec<_>>();
                    let mut actual = (0..count)
                        .map(|n| format!("i64 %{}", if n == tail { "b" } else { "a" }))
                        .collect::<Vec<_>>();
                    let address = format!("ptr sret([2 x i64]){attribute} %out");
                    formals.insert(position, address.clone());
                    actual.insert(position, address);
                    let module = forge_codegen::ir::text::parse_module(&format!(
                        r#"
define compiler_pointer_boundary void @write_boundary({}) {{
entry:
    %sum = add i64 %p0, %p{tail}
    store i64 %sum, ptr %out
    %tail = getelementptr i64, ptr %out, i64 1
    %bits = xor i64 %p1, %p{tail}
    store i64 %bits, ptr %tail
    ret void
}}
define {base_convention} void @invoke_boundary(ptr %callee, ptr %out, i64 %a, i64 %b) {{
entry:
    call compiler_pointer_boundary void %callee({})
    ret void
}}
"#,
                        formals.join(", "),
                        actual.join(", "),
                    ))
                    .unwrap();
                    let compile = |entry| {
                        backend
                            .compile(&FunctionRequest {
                                input: CompileInput::Module {
                                    module: &module,
                                    entry: FuncRef::new(entry),
                                },
                                options: &options,
                                abi: &boundary_abi,
                                resources: &CompileResources::default(),
                            })
                            .unwrap()
                    };
                    let callee = compile(0);
                    let caller = compile(1);
                    callee.validate().unwrap();
                    caller.validate().unwrap();
                    let plan = &callee.signature.original_entry_plan;
                    let address = plan.hidden.sret.as_ref().unwrap();
                    if let Some(reg) = address.as_reg() {
                        assert_eq!(plan.args[position].place.as_reg(), Some(reg));
                    } else {
                        assert_eq!(plan.args[position].place, address.as_placement());
                    }
                    // 回显属于目标约定：有些系统 ABI 只传隐藏地址，不把它作为返回值。
                    // 独立发行后端生成完整计划，避免把某个平台的回显规则强加给所有目标。
                    let reference = native
                        .compile(&FunctionRequest {
                            input: CompileInput::Module {
                                module: &module,
                                entry: FuncRef::new(0),
                            },
                            options: &options,
                            abi: &boundary_abi,
                            resources: &CompileResources::default(),
                        })
                        .unwrap();
                    reference.validate().unwrap();
                    assert_eq!(plan, &reference.signature.original_entry_plan);
                    let pointer_bytes = callee.signature.target.data_layout().pointer_size(0);
                    let pointer_align = callee.signature.target.data_layout().pointer_align(0);
                    if stack_only {
                        assert!(
                            matches!(address, forge_abi::PointerLoc::Stack { size, align: 16, .. } if *size == pointer_bytes)
                        );
                    } else if position >= registers.len() {
                        assert!(
                            matches!(address, forge_abi::PointerLoc::Stack { size, align, .. } if *size == pointer_bytes && *align >= pointer_align)
                        );
                    } else {
                        assert!(address.as_reg().is_some());
                    }
                    assert!(
                        callee.function.relocations.is_empty()
                            && caller.function.relocations.is_empty()
                    );
                    let callee_memory = ExecutableMemory::new(&callee.function.code).unwrap();
                    let caller_memory = ExecutableMemory::new(&caller.function.code).unwrap();
                    // SAFETY: 外层指针及标量遵守目标 C ABI，内部双方使用同一显式计划；
                    // 完整映射和独立动态库的结果拥有者覆盖整个调用。
                    let invoke: unsafe extern "C" fn(*const u8, *mut u64, u64, u64) =
                        unsafe { caller_memory.get_fn(0).unwrap() };
                    for (a, b) in [
                        (0u64, 0u64),
                        (17, 73),
                        (u64::MAX, 1),
                        (1 << 63, 0x1234_5678_9abc_def0),
                    ] {
                        let mut buffer = [12345u64; 4];
                        unsafe { invoke(callee_memory.as_ptr(), buffer.as_mut_ptr().add(1), a, b) };
                        executions += 1;
                        assert_eq!(
                            buffer,
                            [12345, a.wrapping_add(b), a ^ b, 12345],
                            "stack={stack_only} position={position} inreg={inreg} {:?}",
                            options.opt_level()
                        );
                    }
                    eprintln!(
                        "PLUGIN-SRET-BOUNDARY stack={stack_only} position={position} inreg={inreg} level={level} executions=4"
                    );
                }
            }
        }
    }
    let mut marked_abi = abi.clone();
    marked_abi
        .insert_rules_toml(&format!(
            r#"
name = 'compiler_inreg'
parent = '{base_convention}'
aliases = []
classify = [{{ inreg=true, when={{kind='float'}}, do={{direct={{pool='marked_input'}}}} }}]
ret_classify = [{{ inreg=true, when={{kind='float'}}, do={{direct={{pool='marked_output'}}}} }}]
"#
        ))
        .unwrap();
    let mut binding = marked_abi.binding(isa, base_convention).unwrap().clone();
    binding.conv = "compiler_inreg".into();
    binding.frontend.clear();
    // 由已有浮点分类取实际寄存器池，不假定 SIMD 名称或特定 ISA 的寄存器编号。
    let float_pool = &abi.rules(base_convention).unwrap().float_pool;
    let floating = &abi.binding(isa, base_convention).unwrap().pools[float_pool];
    assert!(floating.len() >= 2);
    binding.pools.insert(
        "marked_input".into(),
        vec![floating[floating.len() - 1].clone()],
    );
    binding.pools.insert(
        "marked_output".into(),
        vec![floating[floating.len() - 2].clone()],
    );
    marked_abi.insert_binding(binding).unwrap();
    let marked_source = forge_codegen::ir::text::parse_module(&format!(
        r#"
define compiler_inreg inreg double @marked_double(double inreg %value) {{
entry:
    %doubled = fadd double %value, %value
    ret double %doubled
}}
define {base_convention} i64 @marked_indirect(ptr %callee, i64 %bits) {{
entry:
    %value = bitcast i64 %bits to double
    %result = call compiler_inreg inreg double %callee(double inreg %value)
    %bits_out = bitcast double %result to i64
    ret i64 %bits_out
}}
"#
    ))
    .unwrap();
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let compile_marked = |entry| {
            backend
                .compile(&FunctionRequest {
                    input: CompileInput::Module {
                        module: &marked_source,
                        entry: FuncRef::new(entry),
                    },
                    options: &options,
                    abi: &marked_abi,
                    resources: &CompileResources::default(),
                })
                .unwrap()
        };
        let callee = compile_marked(0);
        let caller = compile_marked(1);
        assert!(callee.function.relocations.is_empty() && caller.function.relocations.is_empty());
        let plan = &callee.signature.original_entry_plan;
        let input = plan.args[0].place.as_reg().unwrap();
        assert!(matches!(plan.ret, forge_abi::RetLoc::Reg { ref reg } if reg != input));
        let callee_memory = ExecutableMemory::new(&callee.function.code).unwrap();
        let caller_memory = ExecutableMemory::new(&caller.function.code).unwrap();
        // SAFETY: 两份真实 DLL 产物、结果句柄和映射保活，外层遵守本机 C ABI；
        // 内部函数指针使用请求明确声明的独立输入与返回寄存器。
        let callable: unsafe extern "C" fn(*const u8, u64) -> u64 =
            unsafe { caller_memory.get_fn(0).unwrap() };
        for value in [0.0f64, -0.0, 1.25, -7.5, f64::INFINITY] {
            assert_eq!(
                unsafe { callable(callee_memory.as_ptr(), value.to_bits()) },
                (value + value).to_bits()
            );
            executions += 1;
        }
    }
    let mut lengths = Vec::new();
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let artifact = backend
            .compile(&FunctionRequest {
                input: CompileInput::Function {
                    function: &function,
                    target: None,
                },
                options: &options,
                abi: &abi,
                resources: &CompileResources::default(),
            })
            .unwrap();
        artifact.validate().unwrap();
        assert!(artifact.function.relocations.is_empty());
        assert_eq!(artifact.signature.source.returns.len(), 1);
        assert_eq!(
            artifact.signature.original_entry_plan,
            reference.signature.original_entry_plan
        );
        assert_eq!(
            artifact.signature.target.data_layout(),
            reference.signature.target.data_layout()
        );
        let memory = ExecutableMemory::new(&artifact.function.code).unwrap();
        // SAFETY: 无参数整数求和，没有外部引用；完整产物及映射在调用期间存活。
        let function: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0).unwrap() };
        assert_eq!(unsafe { function() }, 36);
        executions += 1;
        lengths.push(artifact.function.code.len());
    }
    assert!(
        lengths[1] < lengths[0],
        "独立编译的插件必须实际消费每次请求的 O0/O2"
    );
    let module = forge_codegen::ir::text::parse_module(
        r#"
@value = global i64 17
define i64 @callee() { entry: ret i64 23 }
define i64 @caller() {
entry:
    %a = call i64 @callee()
    %b = load i64, ptr @value
    %result = add i64 %a, %b
    ret i64 %result
}
"#,
    )
    .unwrap();
    let artifact = backend
        .compile(&FunctionRequest {
            input: CompileInput::Module {
                module: &module,
                entry: FuncRef::new(1),
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &CompileResources::default(),
        })
        .unwrap();
    artifact.validate().unwrap();
    assert!(
        artifact
            .function
            .relocations
            .iter()
            .any(|r| matches!(r.symbol, forge_codegen::SymbolRef::Function(_)))
    );
    assert!(
        artifact
            .function
            .relocations
            .iter()
            .any(|r| matches!(r.symbol, forge_codegen::SymbolRef::Global(_)))
    );
    let callee = backend
        .compile(&FunctionRequest {
            input: CompileInput::Module {
                module: &module,
                entry: FuncRef::new(0),
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &CompileResources::default(),
        })
        .unwrap();
    callee.validate().unwrap();
    let alignment = usize::try_from(artifact.function.alignment).unwrap();
    let caller_offset = callee.function.code.len().div_ceil(alignment) * alignment;
    let data_layout = module.types.layout(TypeId::I64).unwrap();
    let data_alignment = usize::try_from(data_layout.align).unwrap();
    let data_offset =
        (caller_offset + artifact.function.code.len()).div_ceil(data_alignment) * data_alignment;
    let mut image = vec![0; data_offset + usize::try_from(data_layout.size).unwrap()];
    image[..callee.function.code.len()].copy_from_slice(&callee.function.code);
    image[caller_offset..caller_offset + artifact.function.code.len()]
        .copy_from_slice(&artifact.function.code);
    let endian = artifact.signature.target.endian();
    image[data_offset..].copy_from_slice(&match endian {
        forge_codegen::ir::Endianness::Little => 17u64.to_le_bytes(),
        forge_codegen::ir::Endianness::Big => 17u64.to_be_bytes(),
    });
    let mut memory = ExecutableMemory::new_writable(&image).unwrap();
    let base = memory.as_ptr() as u64;
    let mut retained_encoding = None;
    for relocation in &artifact.function.relocations {
        let target = match relocation.symbol {
            forge_codegen::SymbolRef::Function(id) if id == FuncRef::new(0) => base,
            forge_codegen::SymbolRef::Global(id) if id.index() == 0 => base + data_offset as u64,
            _ => panic!("独立模块夹具出现未知重定位：{relocation:?}"),
        };
        forge_codegen::machine::reloc_patcher::apply_relocation(
            &mut image[caller_offset..caller_offset + artifact.function.code.len()],
            relocation,
            target,
            base + caller_offset as u64,
            artifact.relocations.patcher().unwrap(),
        )
        .unwrap();
        // 保存实际 ISA 字段及成功编码的字节，释放宿主对象后再次验证实例能力。
        // 连续整数与指令位段是不同能力，不能用固定八字节空语义替代所有后端。
        if retained_encoding.is_none() {
            let offset = relocation.offset;
            let end = offset + usize::try_from(relocation.kind.width_bytes()).unwrap();
            let value = relocation
                .kind
                .resolve(
                    target,
                    relocation.addend,
                    base + u64::try_from(caller_offset + offset).unwrap(),
                )
                .unwrap();
            retained_encoding = Some((
                relocation.clone(),
                artifact.function.code[offset..end].to_vec(),
                value,
                image[caller_offset + offset..caller_offset + end].to_vec(),
            ));
        }
    }
    // SAFETY: 尚未执行且只有本测试拥有映射；完整字段由实际 DLL 结果能力编码完成。
    unsafe { memory.modify(|destination| destination[..image.len()].copy_from_slice(&image)) }
        .unwrap();
    memory.seal().unwrap();
    let module_function: unsafe extern "C" fn() -> i64 =
        unsafe { memory.get_fn(caller_offset).unwrap() };
    // SAFETY: 两个函数及只读 i64 在同一映射中，所有符号已解析；两个产物仍保活库。
    assert_eq!(unsafe { module_function() }, 40);
    executions += 1;
    drop(memory);
    drop(callee);
    drop(artifact);
    drop(plugin);
    drop(loader);
    drop(registry);
    let final_artifact = backend
        .compile(&FunctionRequest {
            input: CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &CompileResources::default(),
        })
        .unwrap();
    drop(backend);
    let patcher = final_artifact.relocations.patcher().unwrap().unwrap();
    let (relocation, mut field, value, expected) = retained_encoding.unwrap();
    patcher
        .encode(
            &mut field,
            relocation.kind,
            &relocation.reloc,
            value,
            relocation.endian,
        )
        .unwrap();
    assert_eq!(field, expected);
    // 真实远端失败响应仍需释放临时结果，且不能提交截断字段。
    let mut invalid = [0xa5u8; 1];
    assert!(
        patcher
            .encode(
                &mut invalid,
                forge_codegen::RelocKind::absolute(1),
                "",
                256,
                forge_codegen::ir::Endianness::Little,
            )
            .is_err()
    );
    assert_eq!(invalid, [0xa5]);
    let memory = ExecutableMemory::new(&final_artifact.function.code).unwrap();
    // SAFETY: 所有外借宿主对象已释放，产物仍保活远端结果和动态库；函数同为整数求和。
    let callable: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0).unwrap() };
    assert_eq!(unsafe { callable() }, 36);
    executions += 1;
    assert_eq!(executions, 134, "所有原始调用场景都必须实际执行");
    println!(
        "PLUGIN-COMPAT-EXECUTION isa={isa} calls={executions} source_sret_cases=24 boundary_sret_cases=96 floating_calls=10 options_calls=2 module_calls=1 retained_calls=1"
    );
    println!(
        "{}",
        forge_test_model::MatrixReport::new(
            "plugin-compatibility-native",
            vec![forge_test_model::CaseResult {
                name: isa.into(),
                outcome: forge_test_model::Outcome::Executed,
            }],
        )
        .unwrap()
        .event_line()
        .unwrap()
    );
}
