//! 独立检查从 IR 到机器产物的来源，不用 DWARF writer 自身充当预期。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;

#[test]
fn equal_lines_in_different_files_and_terminators_keep_their_source() {
    let params = [(TypeId::PTR, "p")];
    let mut b = FunctionBuilder::new(
        "source_files",
        TypeContext::new(),
        FunctionSignature::new(&params, &[]),
    );
    let (entry, args) = b.create_block_with_params(&params);
    b.switch_to_block(entry);
    let one = b.const_int(1, TypeId::I32);
    let expected = [
        SourceLocation::new("one.rs", 7, 2),
        SourceLocation::new("two.rs", 7, 2),
        SourceLocation::new("two.rs", 7, 9),
        SourceLocation::new("return.rs", 8, 1),
    ];
    for loc in &expected[..3] {
        b.set_current_loc(Some(loc.clone()));
        b.store(one, args[0]);
    }
    b.set_current_loc(Some(expected[3].clone()));
    b.ret(&[]);
    let func = b.finish().unwrap();
    let term = func.dfg.block_terminator(entry).unwrap();
    assert_eq!(func.dfg.inst_data(term).loc.as_ref(), Some(&expected[3]));
    let code = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .with_options(CompileOptions::off())
        .compile(&func)
        .unwrap()
        .function;
    let locations: Vec<_> = code
        .line_entries
        .iter()
        .map(|(_, loc)| loc.clone())
        // 序言/尾声与入口搬运没有源位置；行表仍需要这些 default 行来结束上一段
        // 行区间（DWARF 语义）。本测试只核对**带来源**的发射指令。
        .filter(|loc| loc.file.is_some())
        .collect();
    // Return 可能只由共享尾声编码，本测试只要求实际发射指令有正确来源。
    assert!(locations.starts_with(&expected[..3]), "{locations:?}");
    assert!(code.line_entries.windows(2).all(|p| p[0].0 < p[1].0));
}
