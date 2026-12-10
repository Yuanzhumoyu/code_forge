use forge_ir::Module;
use forge_ir_llvm::parse_module;

#[test]
fn forward_aliases_and_structs_have_complete_target_layouts() {
    for bits in [8, 16, 24, 32, 64, 128, 256] {
        let source = format!(
            r#"target datalayout = "E-p:{bits}:8-i24:8"
%outer = type {{ %array, %pair }}
%array = type [3 x %pair]
%pair = type <{{ %scalar, %pointer }}>
%scalar = type i24
%pointer = type ptr
@object = global %outer zeroinitializer
declare void @take(ptr byval(%array))
"#
        );
        let module = parse_module(&source).unwrap();
        let restored = Module::from_binary(&module.to_binary()).unwrap();
        let printed = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
            .expect("print");
        let reparsed = parse_module(&printed).unwrap();
        for candidate in [&module, &restored, &reparsed] {
            let global = candidate
                .get_global(candidate.find_global("object").unwrap())
                .unwrap();
            // Packed pair: three integer bytes plus target pointer bytes.
            let expected = 4 * (3 + bits / 8);
            assert_eq!(candidate.types.layout(global.ty).unwrap().size, expected);
            assert_eq!(global.init.as_ref().unwrap().len(), expected as usize);
            let take = candidate.get_function(forge_ir::FuncRef::new(0));
            let byval = take.param_attrs[0].byval.unwrap();
            assert_eq!(
                candidate.types.layout(byval).unwrap().size,
                3 * (3 + bits / 8)
            );
        }
        assert_eq!(
            forge_ir::text::TextExt::to_text(&reparsed, &forge_ir_llvm_text::LlvmPrint)
                .expect("print"),
            printed
        );
    }
}

#[test]
fn rejects_cycles_missing_and_duplicate_definitions_but_accepts_pointer_recursion() {
    for source in [
        "%a = type [1 x %b] %b = type { %a }",
        "%a = type <2 x %b> %b = type %a",
        "%a = type %b %b = type %a",
        "%a = type { %missing }",
        "%a = type i32 %a = type i64",
    ] {
        assert!(parse_module(source).is_err(), "{source}");
    }
    parse_module("%node = type { i8, ptr } @head = global %node zeroinitializer").unwrap();
    // Many aliases used to exceed the fixed number of placeholder refill passes.
    let mut source = String::new();
    for index in 0..128 {
        source.push_str(&format!("%t{index} = type %t{}\n", index + 1));
    }
    source.push_str("%t128 = type i32\n@value = global %t0 42");
    let module = parse_module(&source).unwrap();
    assert_eq!(
        module
            .get_global(module.find_global("value").unwrap())
            .unwrap()
            .ty,
        forge_ir::TypeId::I32
    );
}
