//! 手算字节验证前缀语义，与发行 x86 的字节表不同。
include!("isa/declarations/prefix_contract.rs");

fn check(text: &str, bytes: &[u8]) {
    let inst = target::assemble(text).unwrap();
    assert_eq!(target::encode(&inst).unwrap(), bytes, "{text}");
    assert_eq!(target::decode(bytes), Some((inst, bytes.len())), "{text}");
    for len in 0..bytes.len() {
        assert!(
            target::decode(&bytes[..len]).is_none(),
            "{text}: truncated {len}"
        );
        assert!(target::decode_partial(&bytes[..len]).unwrap_err() <= len);
    }
}

#[test]
fn sizes_extensions_and_opcode_registers_consume_declared_bytes() {
    check("move B16, A16", &[0xA0, 0xB1, 0x89, 0xC9]);
    check("move B24, A24", &[0xA1, 0xB1, 0x89, 0xC9]);
    check("move B32, A32", &[0xB1, 0x89, 0xC9]);
    check("move B64, A64", &[0xB9, 0x89, 0xC9]);
    check("width24", &[0xA1, 0x22]);
    check("width32", &[0x22]);
    check("single B16", &[0xA0, 0xA3, 0xB1, 0x51]);
    check("single B24", &[0xA1, 0xA3, 0xB1, 0x51]);
    check("single B64", &[0xA3, 0xB9, 0x51]);
    check("escaped C32", &[0xA5, 0x90, 0x59]);
    check("load A24, [B16]", &[0xA1, 0xA2, 0xB1, 0x8B, 0x09]);
    // 核心不能仍把 x86 常量当成这些前缀。
    for bytes in [&[0x66, 0xB1, 0x89, 0xC9][..], &[0xD5, 0x90, 0x59]] {
        assert!(target::decode(bytes).is_none());
    }
}

#[test]
fn selection_markers_and_literal_prefixes_share_candidate_matching() {
    check("plain", &[0x20]);
    check("first", &[0xA3, 0x20]);
    check("second", &[0xA4, 0x20]);
    check("pair", &[0xA4, 0xA3, 0x21]);
    check("literal", &[0x70, 0x71, 0x21]);
    check("vector V0, V1", &[0xA4, 0xC4, 0xC1, 0x78, 0x58, 0xC9]);
    assert!(target::decode(&[0xA3, 0xC4, 0xC1, 0x78, 0x58, 0xC9]).is_none());
    assert!(target::decode(&[0xA3, 0x21]).is_none());
    assert!(target::decode(&[0x71, 0x70, 0x21]).is_none());
    assert!(target::decode(&[0xA5]).is_none());
    assert_eq!(target::decode_partial(&[0xA5]), Err(0));
}

#[test]
fn a_single_declared_rex2_prefix_needs_no_other_prefix_family() {
    let inst = rex2_only::assemble("escape R").unwrap();
    let bytes = [0xA5, 0x90, 0x51];
    assert_eq!(rex2_only::encode(&inst).unwrap(), bytes);
    assert_eq!(rex2_only::decode(&bytes), Some((inst, 3)));
    assert_eq!(rex2_only::decode_partial(&bytes[..1]), Err(0));
    assert_eq!(rex2_only::decode_partial(&bytes[..2]), Err(2));
}
