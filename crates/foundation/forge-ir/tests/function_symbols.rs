//! 符号属性必须跨文本和二进制往返保留，链接器才能实施模块作用域。
use forge_ir::{CallConvId, FuncRef, Module, ir::symbol::Linkage};
use forge_ir_llvm::parse_module;

#[test]
fn function_linkage_survives_text_and_binary_roundtrip() {
    for (spelling, linkage) in [
        ("external", Linkage::External),
        ("internal", Linkage::Internal),
        ("private", Linkage::Private),
        ("weak", Linkage::WeakAny),
        ("weak_odr", Linkage::WeakODR),
        ("linkonce", Linkage::LinkOnceAny),
        ("linkonce_odr", Linkage::LinkOnceODR),
        ("available_externally", Linkage::AvailableExternally),
    ] {
        for prefix in ["", "dso_local ", "fastcc ", "dso_local fastcc "] {
            let source = format!("define {spelling} {prefix}i32 @helper() {{ entry: ret i32 7 }}");
            let module = parse_module(&source).unwrap_or_else(|e| panic!("{source}: {e}"));
            let text = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            for back in [
                parse_module(&text).unwrap_or_else(|e| panic!("{text}: {e}")),
                Module::from_binary(&module.to_binary()).unwrap(),
            ] {
                let function = back.get_function(FuncRef::new(0));
                assert_eq!(function.symbol.linkage, linkage, "{source}");
                assert_eq!(function.symbol.dso_local, prefix.contains("dso_local"));
                assert_eq!(
                    function.calling_convention,
                    CallConvId::from_text(if prefix.contains("fastcc") {
                        "fastcc"
                    } else {
                        ""
                    })
                    .unwrap()
                );
            }
        }
    }
}

#[test]
fn declarations_keep_calling_convention_and_definitions_keep_comdat() {
    let module = parse_module(
        r#"
$group = comdat any
declare fastcc i32 @outside()
define linkonce_odr i32 @inside() comdat $group { entry: ret i32 3 }
"#,
    )
    .unwrap();
    for back in [
        parse_module(
            &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print"),
        )
        .unwrap(),
        Module::from_binary(&module.to_binary()).unwrap(),
    ] {
        assert_eq!(
            back.get_function(FuncRef::new(0)).calling_convention,
            CallConvId::from_text("fastcc").unwrap()
        );
        let cid = back.get_function(FuncRef::new(1)).symbol.comdat.unwrap();
        // 源语法的$前缀不进入规范名字；两种查询拼写必须落到相同组身份。
        assert_eq!(back.get_comdat(cid).name.as_str(), "group");
        assert_eq!(back.find_comdat("group"), Some(cid));
        assert_eq!(back.find_comdat("$group"), Some(cid));
    }
}

#[test]
fn declaration_call_attributes_survive_text_and_binary_roundtrip() {
    let module = parse_module(
        r#"
%Pair = type { i32, i32 }
declare signext i8 @outside(i8 zeroext, ptr byval(%Pair) align 16, ptr sret(%Pair), i32 inreg)
"#,
    )
    .unwrap();
    for back in [
        parse_module(
            &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print"),
        )
        .unwrap(),
        Module::from_binary(&module.to_binary()).unwrap(),
        module,
    ] {
        let f = back.get_function(FuncRef::new(0));
        assert!(f.ret_attrs[0].signext);
        assert!(f.param_attrs[0].zeroext);
        let byval = f.param_attrs[1].byval.unwrap();
        let sret = f.param_attrs[2].sret.unwrap();
        assert_eq!(f.types.borrow().layout(byval).unwrap().size, 8);
        assert_eq!(byval, sret);
        assert_eq!(f.param_attrs[1].align, 16);
        assert!(f.param_attrs[3].inreg);
    }
}
