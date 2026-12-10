//! 解析器拆分后的打印/往返集成测试（原属 forge-ir 的单元测试）。
//!
//! 放这里而不是 `forge-ir` 的单元测试：forge-ir 只把本 crate 作 dev-dependency，
//! 单元测试（cfg(test)）引用它会形成 dev 环并拿到第二份 `forge_ir` 类型。

/// 三段浮点格式的文本往返：`bf16` 与任意 `f<exp>_<mant>`（`f5_2` = 1+5+2 = 8 位）
/// 打印 → 解析 → 打印必须稳定，且总位宽来自格式本身。
#[test]
fn float_fmt_text_roundtrip_bf16_and_custom() {
    use forge_ir::FuncRef;
    use forge_ir_llvm_parser::parse_module;

    let src = "define bf16 @ret_bf16(bf16 %x) {\nentry:\n  ret bf16 %x\n}\n\
               define f5_2 @ret_custom(f5_2 %x) {\nentry:\n  ret f5_2 %x\n}\n";
    let m = parse_module(src).expect("parse bf16/f5_2");
    let text1 = forge_ir::text::llvm::print::module_to_string(&m);
    assert!(text1.contains("bf16"), "bf16 打印缺失: {text1}");
    assert!(text1.contains("f5_2"), "f5_2 打印缺失: {text1}");

    let m2 = parse_module(&text1).expect("re-parse");
    let text2 = forge_ir::text::llvm::print::module_to_string(&m2);
    assert_eq!(text1, text2, "打印→解析→打印 必须稳定");

    let bf16_ret = m2.get_function(FuncRef::new(0)).return_types();
    let custom_ret = m2.get_function(FuncRef::new(1)).return_types();
    assert_eq!(m2.types.scalar_bits(bf16_ret[0]), Some(16), "bf16 总位宽");
    assert_eq!(m2.types.scalar_bits(custom_ret[0]), Some(8), "f5_2 总位宽");
}

/// 显式 LLVM 打印入口与 LLVM 包装器一致（`Display` 已切到 Forge）。
#[test]
fn explicit_llvm_print_entry_matches_llvm_wrapper() {
    use forge_ir::text::llvm::print;
    use forge_ir_llvm_parser::parse_module;

    let module = parse_module("define i32 @f() { entry: ret i32 42 }").unwrap();
    assert_eq!(
        print::module_to_string(&module),
        forge_ir::text::display::LlvmModuleDisplay(&module).to_string()
    );
    let func = module.iter_functions().next().unwrap();
    assert_eq!(
        print::function(&func),
        forge_ir::text::display::function_to_string(&func)
    );
}

/// Format 模板入口：String/Cursor/File 都是 io::Write/io::BufRead。
#[test]
fn llvm_text_format_roundtrips_through_files() {
    use forge_ir::text::{Format, PrintCtx};

    let fmt = forge_ir_llvm_parser::LlvmText;
    let src = "define i32 @f(i32 %x) {\nentry:\n  %y = add i32 %x, 1\n  ret i32 %y\n}\n";
    let m: forge_ir::Module = fmt.from_str(src).unwrap();

    let dir = std::env::temp_dir().join(format!("forge-llvm-text-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m.ll");
    {
        let file = std::fs::File::create(&path).unwrap();
        let mut out = std::io::BufWriter::new(file);
        fmt.write(&m, PrintCtx::default(), &mut out).unwrap();
    }
    let file = std::fs::File::open(&path).unwrap();
    let m2: forge_ir::Module = fmt.read(std::io::BufReader::new(file)).unwrap();
    assert_eq!(
        forge_ir::text::llvm::print::module_to_string(&m),
        forge_ir::text::llvm::print::module_to_string(&m2)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
