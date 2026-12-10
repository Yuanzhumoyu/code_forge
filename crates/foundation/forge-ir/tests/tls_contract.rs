//! TLS 模型是链接契约，不能在文本、缓存或目标指针布局中丢失或截断。
use forge_ir::*;

const MODELS: [TlsModel; 4] = [
    TlsModel::GeneralDynamic,
    TlsModel::LocalDynamic,
    TlsModel::InitialExec,
    TlsModel::LocalExec,
];

fn module_with_address(bits: u32, endian: Endianness, model: TlsModel) -> (Module, Inst) {
    let mut module = Module::new();
    let mut global = GlobalVariable::mutable("state", TypeId::I32).with_init(vec![0; 4]);
    // 符号的默认模型与某次访问模型允许不同：后者必须由访问指令自身保存。
    global.symbol.tls_model = Some(TlsModel::GeneralDynamic);
    let global = module.add_global(global).unwrap();
    let mut builder = FunctionBuilder::new(
        "address",
        module.types.clone(),
        FunctionSignature::new(&[], &[TypeId::PTR]),
    );
    let mut layout = DataLayout::default();
    layout.pointer_layout.insert(0, (bits / 8, bits / 8));
    layout.endianness = endian;
    builder.set_data_layout(layout);
    builder.create_entry_block();
    let pointer = builder.tls_addr(global, model);
    builder.ret(&[pointer]);
    let function = builder.finish().unwrap();
    let ValueDef::Inst(inst, _) = *function.dfg.value_def(pointer).unwrap() else {
        unreachable!()
    };
    module.add_function(function);
    (module, inst)
}

#[test]
fn address_models_survive_binary_roundtrips_for_target_width_and_endianness() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for model in MODELS {
                let (module, inst) = module_with_address(bits, endian, model);
                module.validate_tls_addresses().unwrap();
                let restored = Module::from_binary(&module.to_binary()).unwrap();
                let function = restored.get_function(FuncRef::new(0));
                Verifier::with_ctx(function.types.clone())
                    .verify(function)
                    .unwrap();
                let address =
                    TlsAddress::decode_inst(function.dfg.inst_data(inst), &function.dfg).unwrap();
                assert_eq!(
                    address,
                    TlsAddress {
                        global: GlobalId::new(0),
                        model
                    }
                );
                assert_eq!(
                    function.types.borrow().data_layout.pointer_size(0),
                    bits / 8
                );
                assert_eq!(function.types.borrow().data_layout.endianness, endian);
                assert_eq!(restored.to_binary(), module.to_binary());
            }
        }
    }
}

#[test]
fn malformed_addresses_fail_verification_and_binary_loading() {
    let (source, inst) = module_with_address(32, Endianness::Big, TlsModel::LocalExec);
    let valid = TlsAddress {
        global: GlobalId::new(0),
        model: TlsModel::LocalExec,
    }
    .immediates();
    for immediates in [
        vec![valid[0]],
        vec![valid[0], Immediate::Uint(4)],
        vec![valid[0], Immediate::Uint(256)],
        vec![valid[0], Immediate::Uint(u64::MAX)],
        vec![valid[0], Immediate::Int(3)],
        vec![Immediate::Func(FuncRef::new(0)), valid[1]],
        vec![valid[0], valid[1], Immediate::Uint(0)],
    ] {
        let mut module = Module::from_binary(&source.to_binary()).unwrap();
        let function = module.get_function_mut(FuncRef::new(0));
        function.dfg.inst_mut(inst).immediates = immediates.into();
        assert!(
            Verifier::with_ctx(function.types.clone())
                .verify(function)
                .is_err()
        );
        assert!(Module::from_binary(&module.to_binary()).is_err());
    }
    let mut module = source;
    let mut flagged = Module::from_binary(&module.to_binary()).unwrap();
    let function = flagged.get_function_mut(FuncRef::new(0));
    function.dfg.inst_mut(inst).flags = InstFlags::NUW;
    assert!(
        Verifier::with_ctx(function.types.clone())
            .verify(function)
            .is_err()
    );
    assert!(Module::from_binary(&flagged.to_binary()).is_err());
    let function = module.get_function_mut(FuncRef::new(0));
    let result = function.dfg.inst_data(inst).results[0];
    function.dfg.set_value_type(result, TypeId::I32);
    assert!(
        Verifier::with_ctx(function.types.clone())
            .verify(function)
            .is_err()
    );
    assert!(Module::from_binary(&module.to_binary()).is_err());
}

#[test]
fn tls_address_cannot_refer_to_an_ordinary_or_missing_global() {
    let (source, inst) = module_with_address(16, Endianness::Little, TlsModel::InitialExec);
    for tls in [None, Some(TlsModel::GeneralDynamic)] {
        let mut module = Module::from_binary(&source.to_binary()).unwrap();
        let mut global = GlobalVariable::mutable("ordinary", TypeId::I32);
        global.symbol.tls_model = tls;
        let global = module.add_global(global).unwrap();
        let reference = if tls.is_none() {
            global
        } else {
            GlobalId::new(u32::MAX)
        };
        module
            .get_function_mut(FuncRef::new(0))
            .dfg
            .inst_mut(inst)
            .immediates[0] = Immediate::Global(reference);
        assert!(module.validate_tls_addresses().is_err());
        assert!(Module::from_binary(&module.to_binary()).is_err());
    }
    let mut module = Module::from_binary(&source.to_binary()).unwrap();
    let instruction = module.get_function_mut(FuncRef::new(0)).dfg.inst_mut(inst);
    instruction.opcode = Opcode::GlobalAddr;
    instruction.immediates.truncate(1);
    assert!(module.validate_tls_addresses().is_err());
    assert!(Module::from_binary(&module.to_binary()).is_err());
}

#[test]
fn explicit_and_llvm_implicit_tls_addresses_preserve_each_access_model() {
    for model in MODELS {
        for address in [
            format!("%p = tls_addr ptr @state, {}\n ret ptr %p", model.name()),
            "ret ptr @state".into(),
        ] {
            let source = format!(
                "@state = thread_local({}) global i32 7\n\
                 define ptr @address() {{ entry: {address}\n }}",
                model.llvm_name()
            );
            let module = forge_ir_llvm::parse_module(&source).unwrap();
            let printed = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            assert!(
                printed.contains(&format!("tls_addr ptr @state, {}", model.name())),
                "{printed}"
            );
            for restored in [
                forge_ir_llvm::parse_module(&printed).unwrap(),
                Module::from_binary(&module.to_binary()).unwrap(),
            ] {
                assert_eq!(
                    restored
                        .get_global(GlobalId::new(0))
                        .unwrap()
                        .symbol
                        .tls_model,
                    Some(model)
                );
                let function = restored.get_function(FuncRef::new(0));
                let (_, instruction) = function
                    .dfg
                    .insts()
                    .find(|(_, i)| i.opcode == Opcode::TlsAddr)
                    .unwrap();
                assert_eq!(
                    TlsAddress::decode_inst(instruction, &function.dfg)
                        .unwrap()
                        .model,
                    model
                );
                assert_eq!(
                    forge_ir::text::TextExt::to_text(&restored, &forge_ir_llvm_text::LlvmPrint)
                        .expect("print"),
                    printed
                );
            }
        }
    }
}

#[test]
fn textual_tls_rejects_missing_models_unknown_names_and_non_tls_symbols() {
    for address in [
        "tls_addr ptr @state",
        "tls_addr ptr @state, unknown_model",
        "tls_addr ptr @state, 256",
        "tls_addr i32 @state, local_exec",
        "tls_addr ptr @missing, local_exec",
        "tls_addr ptr @ordinary, local_exec",
        "tls_addr ptr @state, local_exec, initial_exec",
    ] {
        let source = format!(
            "@state = thread_local global i32 0\n@ordinary = global i32 0\n\
             define ptr @f() {{ entry: %p = {address}\n ret ptr %p\n }}"
        );
        assert!(forge_ir_llvm::parse_module(&source).is_err(), "{address}");
    }
    assert!(forge_ir_llvm::parse_module("@state = thread_local(unknown) global i32 0").is_err());
}
