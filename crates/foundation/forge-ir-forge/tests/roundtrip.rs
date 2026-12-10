//! forge-text v1 往返：LLVM 文本 → IR → forge 文本 → IR → forge 文本，
//! 两次 forge 打印必须逐字节一致。

use forge_ir::text::TextExt;
use forge_ir_forge_text::ForgePrint;

fn roundtrip(src: &str) {
    let m1 = forge_ir_llvm::parse_module(src).unwrap();
    let t1 = TextExt::to_text(&m1, &ForgePrint).expect("print");
    let m2 = forge_ir_forge::parse_module(&t1)
        .unwrap_or_else(|e| panic!("解析 forge 文本失败：{e}\n--- t1 ---\n{t1}"));
    let t2 = TextExt::to_text(&m2, &ForgePrint).expect("print");
    assert_eq!(t1, t2, "\n--- t1 ---\n{t1}\n--- t2 ---\n{t2}");
}

#[test]
fn simple_function_roundtrips() {
    roundtrip(
        "define i32 @add(i32 %a, i32 %b) {\nentry:\n  %s = add i32 %a, %b\n  %c = add i32 %s, 1\n  ret i32 %c\n}",
    );
}

#[test]
fn control_flow_roundtrips() {
    roundtrip(
        "define i32 @sum_to(i32 %n) {\nentry:\n  br label %header\nheader:\n  \
         %i = phi i32 [ 0, %entry ], [ %next, %body ]\n  %c = icmp slt i32 %i, %n\n  \
         br i1 %c, label %body, label %exit\nbody:\n  %next = add i32 %i, 1\n  br label %header\n\
         exit:\n  ret i32 %i\n}",
    );
}

#[test]
fn memory_roundtrips() {
    roundtrip(
        "define i32 @mem(ptr %p) {\nentry:\n  %slot = alloca i32\n  \
         store i32 7, ptr %slot\n  %v = load i32, ptr %slot\n  \
         %q = getelementptr i32, ptr %p, i64 1\n  ret i32 %v\n}",
    );
}

#[test]
fn call_roundtrips() {
    roundtrip(
        "declare i32 @puts(ptr)\ndefine i32 @call_it(ptr %p) {\nentry:\n           %r = call i32 @puts(ptr %p)\n  ret i32 %r\n}",
    );
}

#[test]
fn switch_roundtrips() {
    roundtrip(
        "define i32 @sw(i32 %x) {\nentry:\n  switch i32 %x, label %def [ i32 0, label %a i32 1, label %b ]\n\
         a:\n  ret i32 10\nb:\n  ret i32 20\ndef:\n  ret i32 0\n}",
    );
}

#[test]
fn conversion_roundtrips() {
    roundtrip("define i64 @conv(i32 %x) {\nentry:\n  %y = sext i32 %x to i64\n  ret i64 %y\n}");
}

#[test]
fn globals_roundtrip() {
    roundtrip(
        "@counter = global i32 7\n@arr = constant [3 x i8] c\"hi\\00\"\n@ext = external global i64\n",
    );
}

#[test]
fn vector_const_roundtrips() {
    roundtrip("define <4 x i32> @v() {\nentry:\n  ret <4 x i32> <i32 1, i32 2, i32 3, i32 4>\n}");
}

#[test]
fn attributes_roundtrip() {
    roundtrip(
        "define private signext i8 @f(i8 zeroext %x, ptr byval(i32) align 8 %p) nounwind {\nentry:\n  ret i8 %x\n}",
    );
}

#[test]
fn global_symbol_attrs_roundtrip() {
    roundtrip(
        "@a = internal unnamed_addr global i32 1\n@b = hidden global i32 2\n\
         @c = thread_local(generaldynamic) global i32 0\n",
    );
}

#[test]
fn mem_flags_roundtrip() {
    roundtrip(
        "define void @m(ptr %p) {\nentry:\n  %v = load volatile i32, ptr %p\n  \
         store volatile i32 %v, ptr %p\n  ret void\n}",
    );
}

#[test]
fn variadic_decl_roundtrips() {
    roundtrip(
        "declare i32 @printf(ptr, ...)\ndefine i32 @use(ptr %p) {\nentry:\n  \
         %r = call i32 @printf(ptr %p, i32 1)\n  ret i32 %r\n}",
    );
}

#[test]
fn alloca_alignment_roundtrips() {
    roundtrip("define void @a() {\nentry:\n  %p = alloca i32, align 8\n  ret void\n}");
}

/// Print/Parse 模板入口：Module / Function 都由 ForgePrint/ForgeParser 处理。
#[test]
fn forge_text_print_parse_covers_module_and_function() {
    use forge_ir::text::{Parse, TextExt};

    let parser = forge_ir_forge::ForgeParser;
    let printer = forge_ir_forge_text::ForgePrint;
    let src = "fn @f(i32 %x) -> i32 {\nentry:\n  ret %x\n}\n";
    let m: forge_ir::Module = parser.parse_str(src).unwrap();

    let text = m.to_text(&printer).unwrap();
    assert!(text.contains("fn @f(i32 %x) -> i32"));

    let f: forge_ir::Function = parser.parse_str(src).unwrap();
    assert_eq!(f.name.as_str(), "f");
    let mut fbuf = Vec::new();
    f.write_with(&printer, &mut fbuf).unwrap();
    assert!(String::from_utf8(fbuf).unwrap().contains("fn @f"));
}
