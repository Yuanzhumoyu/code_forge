//! 非内置 ISA 的上下文编码契约；手写字节期望，避免只证明错误也能往返。
include!("isa/declarations/operand_registers.rs");

#[test]
fn big_endian_mixed_width_uses_the_same_operand_contract() {
    use mixed::operand_registers_mixed::{assemble, decode, encode};
    for (text, expected) in [("read Zero", vec![11]), ("long Zero", vec![0, 19])] {
        let inst = assemble(text).unwrap();
        assert_eq!(encode(&inst).unwrap(), expected);
        let (decoded, consumed) = decode(&expected).unwrap();
        assert_eq!(decoded, inst);
        assert_eq!(consumed, expected.len());
    }
    assert!(decode(&[0, 18]).is_none());
    assert!(assemble("long Stack").is_err());
}

#[test]
fn operand_selects_identity_and_sparse_wire_code() {
    use narrow::operand_registers::{Inst, Reg, assemble, decode, disassemble, encode};
    let address = assemble("read StackAlias").unwrap();
    let value = assemble("read Zero").unwrap();
    assert_eq!(address, Inst::Address { reg: Reg::Stack });
    assert_eq!(value, Inst::Value { reg: Reg::Zero });
    for (inst, bytes, text) in [(address, [7], "read Stack"), (value, [11], "read Zero")] {
        assert_eq!(encode(&inst).unwrap().as_slice(), bytes);
        let (decoded, consumed) = decode(&bytes).unwrap();
        assert_eq!(consumed, 1);
        assert_eq!(decoded, inst);
        assert_eq!(disassemble(&decoded), text);
    }
    // 同类不等于可用于该操作数；直接构造指令也必须遵守声明。
    assert!(encode(&Inst::Address { reg: Reg::Zero }).is_err());
    assert!(encode(&Inst::Value { reg: Reg::Stack }).is_err());
    // 同一 opcode 下前候选不接受字段值时，继续查找其它候选。
    assert_eq!(decode(&[5]).unwrap().0, Inst::Fallback { reg: Reg::Zero });
    for byte in [6, 9, 10] {
        assert!(decode(&[byte]).is_none(), "reserved encoding {byte}");
    }
}
