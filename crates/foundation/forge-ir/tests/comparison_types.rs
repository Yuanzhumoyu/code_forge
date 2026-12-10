//! 比较的逻辑结果是 i1 或同形状 i1 向量，与目标指针和计算寄存器宽度无关。
use forge_ir::*;
use forge_ir_llvm::parse_module;

fn verify_roundtrip(source: &str) -> Module {
    let module = parse_module(source).unwrap();
    for function in module.iter_functions() {
        Verifier::with_ctx(function.types.clone())
            .verify(function)
            .unwrap();
    }
    let printed =
        forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint).expect("print");
    let loaded = parse_module(&printed).unwrap();
    assert_eq!(
        forge_ir::text::TextExt::to_text(&loaded, &forge_ir_llvm_text::LlvmPrint).expect("print"),
        printed
    );
    let binary = Module::from_binary(&module.to_binary()).unwrap();
    for function in binary.iter_functions() {
        Verifier::with_ctx(function.types.clone())
            .verify(function)
            .unwrap();
    }
    module
}

#[test]
fn scalar_comparisons_return_i1_for_every_target_width() {
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            for operand in [
                "i1",
                "i7",
                "i16",
                "i32",
                "i64",
                "i128",
                "i257",
                "ptr",
                "ptr addrspace(7)",
                "half",
                "float",
                "double",
            ] {
                let cmp = if ["half", "float", "double"].contains(&operand) {
                    "fcmp olt"
                } else {
                    "icmp ult"
                };
                let source = format!(
                    r#"target datalayout = "{endian}-p:{bits}:8-p7:32:32"
define i1 @compare({operand} %a, {operand} %b) {{
entry:
    %c = {cmp} {operand} %a, %b
    ret i1 %c
}}"#
                );
                let module = verify_roundtrip(&source);
                let function = module.iter_functions().next().unwrap();
                let comparison = function
                    .dfg
                    .insts()
                    .find(|(_, i)| matches!(i.opcode, Opcode::Icmp | Opcode::Fcmp))
                    .unwrap()
                    .1;
                assert_eq!(
                    function.dfg.value_type(comparison.results[0]),
                    Some(TypeId::BOOL)
                );
            }
        }
    }
}

#[test]
fn vector_comparisons_preserve_lane_count_and_scalability() {
    for prefix in ["", "vscale x "] {
        for operand in ["i7", "i32", "ptr", "float", "double"] {
            let cmp = if ["float", "double"].contains(&operand) {
                "fcmp olt"
            } else {
                "icmp ult"
            };
            verify_roundtrip(&format!(
                r#"define <{prefix}4 x i1> @compare(<{prefix}4 x {operand}> %a, <{prefix}4 x {operand}> %b) {{
entry:
    %c = {cmp} <{prefix}4 x {operand}> %a, %b
    ret <{prefix}4 x i1> %c
}}"#
            ));
        }
    }
}

#[test]
fn verifier_rejects_wrong_predicate_shapes() {
    let types = TypeContext::new();
    let src = types.vector_ty(TypeId::I32, 4);
    // 先释放驻留类型的写守卫，循环体的 builder/Verifier 才能读取同一类型表。
    let scalable = types.borrow_mut().scalable_vector_ty(TypeId::BOOL, 4);
    for dst in [
        TypeId::BOOL,
        src,
        types.vector_ty(TypeId::BOOL, 3),
        scalable,
    ] {
        let mut builder = FunctionBuilder::new(
            "bad",
            types.clone(),
            FunctionSignature::new(&[(src, "a"), (src, "b")], &[dst]),
        );
        let (_, args) = builder.create_entry_block();
        let value = builder.emit1(
            Opcode::Icmp,
            args,
            vec![Immediate::IntCC(IntCC::Eq)],
            dst,
            InstFlags::NONE,
        );
        builder.ret(&[value]);
        let function = builder.finish().unwrap();
        let errors = Verifier::with_ctx(types.clone())
            .verify(&function)
            .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| matches!(error, VerifyError::TypeMismatch { .. }))
        );
    }
}

#[test]
fn parser_rejects_invalid_comparison_operand_categories() {
    for (comparison, operand) in [
        ("icmp eq", "float"),
        ("fcmp oeq", "i32"),
        ("icmp eq", "<4 x float>"),
        ("fcmp oeq", "<4 x i32>"),
    ] {
        let source = format!(
            "define void @bad({operand} %a, {operand} %b) {{\nentry:\n    %c = {comparison} {operand} %a, %b\n    ret void\n}}"
        );
        assert!(
            parse_module(&source).is_err(),
            "非法类别应在构造比较时返回错误：{source}"
        );
    }
}

#[test]
fn floating_memory_keeps_its_register_category_and_access_flags() {
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            for float in ["half", "float", "double"] {
                for volatile in ["", "volatile "] {
                    let module = verify_roundtrip(&format!(
                        r#"target datalayout = "{endian}-p:{bits}:8"
define i1 @compare_memory(ptr %p, ptr %q) {{
entry:
    %x = load {volatile}{float}, ptr %p, align 8
    store {volatile}{float} %x, ptr %q, align 8
    %y = load {volatile}{float}, ptr %q, align 8
    %eq = fcmp oeq {float} %x, %y
    ret i1 %eq
}}"#
                    ));
                    let function = module.iter_functions().next().unwrap();
                    let accesses = function
                        .dfg
                        .insts()
                        .filter(|(_, i)| {
                            matches!(
                                i.opcode,
                                Opcode::Load | Opcode::Store | Opcode::Fload | Opcode::Fstore
                            )
                        })
                        .map(|(_, i)| {
                            assert_eq!(i.mem_flags.is_volatile(), !volatile.is_empty());
                            assert!(i.immediates.contains(&Immediate::Uint(8)));
                            i.opcode
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(accesses, [Opcode::Fload, Opcode::Fstore, Opcode::Fload]);
                }
            }
        }
    }
}

#[test]
fn builders_share_comparison_rules_with_text_and_verifier() {
    let types = TypeContext::new();
    for (src, floating) in [
        (types.vector_ty(TypeId::I16, 4), false),
        (types.vector_ty(TypeId::F32, 4), true),
    ] {
        let dst = types.vector_ty(TypeId::BOOL, 4);
        let mut builder = FunctionBuilder::new(
            "vector",
            types.clone(),
            FunctionSignature::new(&[(src, "a"), (src, "b")], &[dst]),
        );
        let (_, args) = builder.create_entry_block();
        let result = if floating {
            builder.fcmp(FloatCC::Olt, args[0], args[1])
        } else {
            builder.icmp(IntCC::Slt, args[0], args[1])
        };
        builder.ret(&[result]);
        let function = builder.finish().unwrap();
        Verifier::with_ctx(types.clone()).verify(&function).unwrap();
    }
}
