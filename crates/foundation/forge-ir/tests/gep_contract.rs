//! 首索引与字段索引的类型推进；动态索引不能隐藏后续结构体或标量错误。
use forge_ir::*;

fn verify(source: &str) -> Result<(), Vec<forge_ir::verify::VerifyError>> {
    let module = forge_ir_llvm_parser::parse_module(source).unwrap();
    Verifier::with_ctx(module.types.clone()).verify(module.iter_functions().next().unwrap())
}

#[test]
fn object_step_and_dynamic_elements_preserve_indexed_type() {
    for expression in [
        "getelementptr {i32, i8}, ptr %base, i64 %index",
        "getelementptr {i32, i8}, ptr %base, i64 %index, i32 1",
        "getelementptr [4 x {i32, i8}], ptr %base, i64 0, i64 %index, i32 1",
        "getelementptr <8 x i1>, ptr %base, i64 0, i64 %index",
    ] {
        let source = format!(
            "define ptr @f(ptr %base, i64 %index) {{ entry: %p = {expression} ret ptr %p }}"
        );
        assert!(verify(&source).is_ok(), "{expression}");
    }
}

#[test]
fn dynamic_elements_do_not_hide_invalid_struct_or_scalar_indices() {
    for expression in [
        "getelementptr {i32, i8}, ptr %base, i64 0, i32 %field",
        "getelementptr [4 x {i32, i8}], ptr %base, i64 0, i64 %index, i32 %field",
        "getelementptr [4 x {i32, i8}], ptr %base, i64 0, i64 %index, i64 1",
        "getelementptr {i32, i8}, ptr %base, i64 0, i32 2",
        "getelementptr {i32, i8}, ptr %base, i64 0, i32 -1",
        "getelementptr i8, ptr %base, i64 0, i64 1",
        "getelementptr [4 x i8], ptr %base, i64 0, i64 %index, i64 1",
        "getelementptr <8 x i1>, ptr %base, i64 0, i64 %index, i64 1",
    ] {
        let source = format!(
            "define ptr @f(ptr %base, i64 %index, i32 %field) {{ entry: %p = {expression} ret ptr %p }}"
        );
        assert!(verify(&source).is_err(), "{expression}");
    }
}
