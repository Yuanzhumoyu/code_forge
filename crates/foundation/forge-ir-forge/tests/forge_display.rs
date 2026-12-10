//! Forge 文本方言打印机（S1.1b）的形态测试。
//!
//! 用 LLVM 解析器构造 IR，再检查 `text::forge::print` 的输出符合
//! `docs/plans/forge-ir-text-syntax.md` 的核心写法（类型一次、块参数、
//! `%block` 引用、`const` 内联）。

use forge_ir::text::TextExt;
use forge_ir_forge_text::ForgePrint;

#[test]
fn simple_function_uses_type_once_and_const_inline() {
    let m = forge_ir_llvm::parse_module(
        "define i32 @add(i32 %a, i32 %b) {\nentry:\n  %s = add i32 %a, %b\n  %c = add i32 %s, 1\n  ret i32 %c\n}",
    )
    .unwrap();
    let text = TextExt::to_text(&m, &ForgePrint).expect("print");
    assert!(text.contains("fn @add(i32 %a, i32 %b) -> i32 {"), "{text}");
    assert!(text.contains("iadd %a, %b"), "{text}");
    assert!(text.contains("const i32 1"), "{text}");
    assert!(text.contains("ret %"), "{text}");
}

#[test]
fn control_flow_uses_block_params_and_percent_refs() {
    let m = forge_ir_llvm::parse_module(
        "define i32 @sum_to(i32 %n) {\nentry:\n  br label %header\nheader:\n  \
         %i = phi i32 [ 0, %entry ], [ %next, %body ]\n  %c = icmp slt i32 %i, %n\n  \
         br i1 %c, label %body, label %exit\nbody:\n  %next = add i32 %i, 1\n  br label %header\n\
         exit:\n  ret i32 %i\n}",
    )
    .unwrap();
    let text = TextExt::to_text(&m, &ForgePrint).expect("print");
    assert!(text.contains("(i32 %"), "块参数缺失：{text}");
    assert!(text.contains("jmp %header"), "{text}");
    assert!(text.contains("br %"), "{text}");
    assert!(text.contains("icmp slt %"), "{text}");
}

#[test]
fn memory_ops_print_explicit_types_where_required() {
    let m = forge_ir_llvm::parse_module(
        "define i32 @mem(ptr %p) {\nentry:\n  %slot = alloca i32, align 4\n  \
         store i32 7, ptr %slot, align 4\n  %v = load i32, ptr %slot, align 4\n  \
         %q = getelementptr i32, ptr %p, i64 1\n  ret i32 %v\n}",
    )
    .unwrap();
    let text = TextExt::to_text(&m, &ForgePrint).expect("print");
    assert!(text.contains("alloca i32"), "{text}");
    assert!(text.contains("store const i32 7, %"), "{text}");
    assert!(text.contains("load i32, %"), "{text}");
    assert!(text.contains("gep i32, %"), "{text}");
}

#[test]
fn metadata_attachments_and_defs_print() {
    let m = forge_ir_llvm::parse_module(
        "define i32 @f(ptr %p) {\nentry:\n  %v = load i32, ptr %p, !tbaa !5\n  ret i32 %v\n}\n\
         !5 = !{!\"root\"}\n",
    )
    .unwrap();
    let text = TextExt::to_text(&m, &ForgePrint).expect("print");
    assert!(text.contains("!tbaa !5"), "{text}");
    assert!(text.contains("!5 = "), "{text}");
}
