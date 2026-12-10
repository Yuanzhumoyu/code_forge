//! 调用描述必须跨文本、二进制和指令克隆保真，包括 void 调用及常量实参属性。
use forge_ir::{FuncRef, Module, Opcode, TypeId};
use forge_ir_llvm::parse_module;

#[test]
fn open_conventions_and_inreg_compose_on_every_function_boundary() {
    for convention in [
        "private_abi",
        "external_abi",
        "weak_odr_custom",
        "cc 731",
        "riscv_vls_cc(128)",
        "fastcc",
        "win64cc",
    ] {
        let source = format!(
            r#"
declare {convention} inreg signext i8 @external(i8 inreg signext)
define {convention} inreg signext i8 @forward(i8 inreg signext %arg, ptr %fp) {{
entry:
    %a = call {convention} inreg signext i8 @external(i8 inreg signext %arg)
    %b = call {convention} inreg signext i8 %fp(i8 inreg signext %a)
    ret i8 %b
}}
"#
        );
        let module = parse_module(&source).unwrap();
        for restored in [
            parse_module(
                &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                    .expect("print"),
            )
            .unwrap(),
            Module::from_binary(&module.to_binary()).unwrap(),
        ] {
            let expected = forge_ir::CallConvId::from_text(convention).unwrap();
            for function in restored.iter_functions() {
                assert_eq!(function.calling_convention, expected);
                assert!(function.ret_attrs[0].inreg && function.ret_attrs[0].signext);
                assert!(function.param_attrs[0].inreg && function.param_attrs[0].signext);
            }
            let function = restored.get_function(FuncRef::new(1));
            let calls = function
                .dfg
                .insts()
                .filter(|(_, i)| matches!(i.opcode, Opcode::Call | Opcode::CallIndirect))
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), 2);
            for (_, call) in calls {
                let site = call.call.as_ref().unwrap();
                assert_eq!(site.convention, Some(expected.clone()));
                assert!(site.ret_attrs[0].inreg && site.ret_attrs[0].signext);
                assert!(call.param_attrs[0].inreg && call.param_attrs[0].signext);
            }
        }
    }
}

#[test]
fn consecutive_survives_declarations_definitions_calls_and_binary() {
    let source = r#"
declare consecutive [2 x i64] @external([2 x i64] consecutive)
define consecutive [2 x i64] @forward([2 x i64] consecutive %arg, ptr %fp) {
entry:
    %a = call consecutive [2 x i64] @external([2 x i64] consecutive %arg)
    %b = call consecutive [2 x i64] %fp([2 x i64] consecutive %a)
    ret [2 x i64] %b
}
"#;
    let module = parse_module(source).unwrap();
    for back in [
        parse_module(
            &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print"),
        )
        .unwrap(),
        Module::from_binary(&module.to_binary()).unwrap(),
    ] {
        for f in back.iter_functions() {
            assert!(f.param_attrs[0].consecutive);
            assert!(f.ret_attrs[0].consecutive);
        }
        let f = back.get_function(FuncRef::new(1));
        let calls = f
            .dfg
            .insts()
            .filter(|(_, i)| matches!(i.opcode, Opcode::Call | Opcode::CallIndirect))
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        for (_, call) in calls {
            assert!(call.param_attrs[0].consecutive);
            assert!(call.call.as_ref().unwrap().ret_attrs[0].consecutive);
        }
    }
    let mut old = module.to_binary();
    assert_eq!(
        forge_ir::check_binary_compat(&old).unwrap().format_version,
        forge_ir::IR_FORMAT_VERSION
    );
    // 版本17没有consecutive字段，必须因版本身份拒绝；当前版本由格式声明给出。
    // 后续新增TLS等协议字段不能使此测试继续假设写侧仍是版本18。
    old[8] = 17;
    assert!(
        Module::from_binary(&old)
            .err()
            .expect("旧格式必须拒绝")
            .to_string()
            .contains("格式版本 17")
    );
}

#[test]
fn open_conventions_compose_with_tail_return_attrs_and_explicit_signatures() {
    for convention in ["c", "private_abi", "cc 731", "win64cc", "fastcc", "sysv64"] {
        for tail in ["", "tail ", "musttail "] {
            let source = format!(
                "define i8 @g(ptr %fp) {{ entry: %x = {tail}call {convention} signext i8 (i32, ...) %fp(i32 3, i64 9) ret i8 %x }}"
            );
            let module = parse_module(&source).unwrap();
            for back in [
                parse_module(
                    &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                        .expect("print"),
                )
                .unwrap(),
                Module::from_binary(&module.to_binary()).unwrap(),
            ] {
                let f = back.get_function(FuncRef::new(0));
                let (_, inst) = f
                    .dfg
                    .insts()
                    .find(|(_, i)| i.opcode == Opcode::CallIndirect)
                    .unwrap();
                let site = inst.call.as_ref().unwrap();
                assert_eq!(
                    site.convention,
                    Some(forge_ir::CallConvId::from_text(convention).unwrap())
                );
                assert_eq!(site.must_tail, tail == "musttail ");
                assert!(site.ret_attrs[0].signext);
                assert!(site.signature.as_ref().unwrap().variadic);
            }
        }
    }
}

#[test]
fn builder_attaches_metadata_to_zero_result_calls() {
    use forge_ir::{
        CallConvId, CallSignature, CallSite, FunctionBuilder, FunctionSignature, TypeContext,
    };
    let mut b = FunctionBuilder::new("void_calls", TypeContext::new(), FunctionSignature::void());
    let (entry, _) = b.create_block_with_params(&[]);
    b.switch_to_block(entry);
    let site = CallSite {
        convention: Some(CallConvId::named("external_abi")),
        signature: Some(CallSignature {
            params: vec![],
            variadic: false,
        }),
        ..Default::default()
    };
    assert!(
        b.call_with_site(FuncRef::new(0), &[], &[], &[], site.clone())
            .is_empty()
    );
    let ptr = b.const_int(0, TypeId::PTR);
    assert!(
        b.call_indirect_with_site(ptr, &[], &[], &[], site)
            .is_empty()
    );
    b.ret(&[]);
    let function = b.finish().unwrap();
    let calls: Vec<_> = function
        .dfg
        .insts()
        .filter(|(_, i)| matches!(i.opcode, Opcode::Call | Opcode::CallIndirect))
        .collect();
    assert_eq!(calls.len(), 2);
    for (_, inst) in calls {
        assert!(inst.results.is_empty());
        assert_eq!(
            inst.call.as_ref().unwrap().convention,
            Some(CallConvId::named("external_abi"))
        );
    }
}

#[test]
fn text_void_calls_have_no_ssa_results_and_preserve_declaration_metadata() {
    let source = r#"
declare declared_result void @write(ptr sret(i64) inreg)
define void @caller(ptr %callee, ptr %out) {
entry:
    call declared_result void @write(ptr sret(i64) inreg %out) nounwind
    tail call declared_result void %callee(ptr sret(i64) inreg %out) nounwind
    ret void
}
"#;
    let module = parse_module(source).unwrap();
    for module in [
        parse_module(
            &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print"),
        )
        .unwrap(),
        Module::from_binary(&module.to_binary()).unwrap(),
        module,
    ] {
        let function = module.get_function(FuncRef::new(1));
        let calls: Vec<_> = function
            .dfg
            .insts()
            .filter(|(_, inst)| matches!(inst.opcode, Opcode::Call | Opcode::CallIndirect))
            .collect();
        assert_eq!(calls.len(), 2);
        for (_, call) in &calls {
            assert!(call.results.is_empty());
            assert_eq!(
                call.call.as_ref().unwrap().convention,
                Some(forge_ir::CallConvId::named("declared_result"))
            );
            assert_eq!(call.param_attrs[0].sret, Some(TypeId::I64));
            assert!(call.param_attrs[0].inreg);
            assert!(call.call.as_ref().unwrap().ret_attrs.is_empty());
        }
        assert!(calls[1].1.flags.contains(forge_ir::InstFlags::TAIL_CALL));
    }
}

#[test]
fn call_metadata_survives_roundtrips_and_clone() {
    let source = r#"
%Pair = type { i32, i32 }
declare signext i8 @signed(i8 zeroext)
declare void @sink(ptr byval(%Pair) align 16)
define i8 @caller(ptr %fp, ptr %p) {
entry:
    %x = call fastcc signext i8 @signed(i8 zeroext 7)
    call void @sink(ptr byval(%Pair) align 16 %p)
    %y = call i8 (i32, ...) %fp(i32 3, i64 9)
    ret i8 %x
}
"#;
    let module = parse_module(source).unwrap();
    let text =
        forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint).expect("print");
    assert!(text.contains("i8 zeroext 7"), "{text}");
    assert!(text.contains("byval(%Pair) align 16"), "{text}");
    for back in [
        parse_module(&text).unwrap(),
        Module::from_binary(&module.to_binary()).unwrap(),
        module,
    ] {
        let f = back.get_function(FuncRef::new(2));
        let calls: Vec<_> = f
            .dfg
            .insts()
            .filter(|(_, i)| matches!(i.opcode, Opcode::Call | Opcode::CallIndirect))
            .collect();
        let (_, first) = calls[0];
        let site = first.call.as_ref().unwrap();
        assert_eq!(site.convention.as_ref().unwrap().to_text(), "fastcc");
        assert!(site.ret_attrs[0].signext);
        assert!(first.param_attrs[0].zeroext);
        assert!(
            first
                .immediates
                .iter()
                .all(|i| !matches!(i, forge_ir::Immediate::Int(_)))
        );
        assert!(calls[1].1.param_attrs[0].byval.is_some());
        let sig = calls[2]
            .1
            .call
            .as_ref()
            .unwrap()
            .signature
            .as_ref()
            .unwrap();
        assert_eq!(sig.params, [TypeId::I32]);
        assert!(sig.variadic);
        let mut cloned = f.clone();
        let id = cloned
            .dfg
            .clone_inst(calls[0].0, first.block, &mut Default::default());
        let copy = cloned.dfg.inst_data(id).call.as_ref().unwrap();
        assert!(copy.ret_attrs[0].signext);
        assert_eq!(copy.convention, site.convention);
    }
}
