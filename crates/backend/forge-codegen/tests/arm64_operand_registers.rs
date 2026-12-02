//! 字段 31 的上下文语义在谱内声明；同时验证 32/64 位视图。
use forge_codegen::arm64::{Reg, assemble, decode, disassemble, encode};

#[test]
fn stack_and_zero_are_distinct_and_follow_operand_context() {
    assert_ne!(Reg::SP, Reg::XZR);
    assert_ne!(Reg::WSP, Reg::WZR);
    for (text, word) in [
        ("add sp, sp, #16", 0x910043ffu32),
        ("adds xzr, sp, #16", 0xb10043ff),
        ("add x0, xzr, x1", 0x8b0103e0),
        ("ldr xzr, [sp, #8]", 0xf94007ff),
        ("str wzr, [sp, #4]", 0xb90007ff),
        ("add wsp, wsp, #16", 0x110043ff),
        ("csel w0, w1, wzr, eq", 0x1a9f0020),
    ] {
        let inst = assemble(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let bytes = encode(&inst).unwrap();
        assert_eq!(bytes, word.to_le_bytes(), "{text}");
        let (decoded, consumed) = decode(&bytes).unwrap();
        assert_eq!(consumed, 4);
        let rendered = disassemble(&decoded);
        let roundtrip = assemble(&rendered).unwrap();
        assert_eq!(encode(&roundtrip).unwrap(), bytes, "{rendered}");
        if text.starts_with("ldr") {
            assert!(rendered.contains("XZR") && rendered.contains("SP"));
        }
        if text.starts_with("str") {
            assert!(rendered.contains("WZR") && rendered.contains("SP"));
        }
    }
    for text in [
        "and sp, x1, x2",
        "add x0, sp, x1, lsr #1",
        "add x0, xzr, #1",
        "adds sp, x1, #1",
        "ldr sp, [x0]",
        "ldr x0, [xzr]",
        "str wsp, [sp]",
        "csel w0, w1, wsp, eq",
        "and xzr, x0, #255",
        "and x0, sp, #255",
    ] {
        assert!(assemble(text).is_err(), "invalid operand accepted: {text}");
    }
}
