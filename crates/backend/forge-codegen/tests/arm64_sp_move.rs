//! SP 和 ZR 共用线码 31，但随指令形态代表不同物理身份，不能扩大寄存器接受集补救。
use forge_codegen::arm64::{Inst, Reg, assemble, decode, encode};

#[test]
fn stack_moves_use_add_zero_and_zero_moves_keep_orr() {
    // 2026-11-10：由 clang --target=aarch64-unknown-linux-gnu 独立汇编核验。
    // 同时保留逐次运行的 clang oracle；手写常量使无工具环境仍能检测错码。
    for (source, word) in [
        ("mov sp, x29", 0x9100_03bfu32),
        ("mov x29, sp", 0x9100_03fd),
        ("mov sp, sp", 0x9100_03ff),
        ("mov wsp, w29", 0x1100_03bf),
        ("mov w29, wsp", 0x1100_03fd),
        ("mov wsp, wsp", 0x1100_03ff),
        ("mov xzr, x1", 0xaa01_03ff),
        ("mov x1, xzr", 0xaa1f_03e1),
        ("mov wzr, w1", 0x2a01_03ff),
        ("mov w1, wzr", 0x2a1f_03e1),
    ] {
        let inst = assemble(source).unwrap_or_else(|error| panic!("{source}: {error}"));
        let bytes = encode(&inst).unwrap();
        assert_eq!(bytes.as_slice(), word.to_le_bytes(), "{source}");
        let (back, used) = decode(&bytes).expect("known encoding");
        assert_eq!(used, bytes.len());
        assert_eq!(encode(&back).unwrap(), bytes, "{source}");
    }
}

#[test]
fn stack_zero_and_mixed_width_operands_cannot_alias() {
    for source in [
        "mov sp, xzr",
        "mov xzr, sp",
        "mov wsp, wzr",
        "mov wzr, wsp",
        "mov sp, w0",
        "mov x0, wsp",
        "mov wsp, x0",
        "mov w0, sp",
    ] {
        assert!(assemble(source).is_err(), "{source}");
    }
    // 直接构造指令也不能绕过操作数契约；两条编码的字段 31 含义不同。
    assert!(
        encode(&Inst::Movx {
            dst: Reg::SP,
            src2: Reg::X1
        })
        .is_err()
    );
    assert!(encode(&Inst::MovFromSpx { dst: Reg::XZR }).is_err());
    assert!(encode(&Inst::MovToSpw { src: Reg::WZR }).is_err());
}
