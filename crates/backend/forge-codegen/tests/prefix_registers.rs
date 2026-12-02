//! 精确字节是独立的前缀字段算术，不用同一编解码器互相证明正确。
include!("isa/declarations/prefix_registers.rs");

fn check(text: &str, expected: &[u8]) {
    let inst = target::assemble(text).unwrap();
    assert_eq!(target::encode(&inst).unwrap(), expected, "{text}");
    let (decoded, used) = target::decode(expected).unwrap();
    assert_eq!(used, expected.len());
    assert_eq!(decoded, inst, "{text}");
}

#[test]
fn fields_use_codes_instead_of_sparse_physical_ids() {
    use forge_codegen::MachineInst;
    let mut field = target::assemble("single A").unwrap();
    field
        .set_reg_field(
            0,
            forge_ir::PReg::new(41, forge_ir::RegClass::GPR(32)),
            forge_ir::RegClass::GPR(32),
        )
        .unwrap();
    assert_eq!(field.reg_field(0), 41);
    assert_eq!(target::encode(&field).unwrap(), [0x41, 0x51]);
    check("move B, A", &[0x41, 0x89, 0xC9]);
    check("move b, a", &[0x66, 0x41, 0x89, 0xC9]);
    check("single B", &[0x41, 0x51]);
    check("single E", &[0xD5, 0x10, 0x51]);
    check("byte byteA, byteA", &[0x40, 0x88, 0xE4]);
    check("vector V1, V2, V0", &[0xC4, 0x61, 0x68, 0x58, 0xC9]);
    check(
        "wide Z0, Z2, Z1, Mask",
        &[0x62, 0x81, 0x6C, 0x43, 0x58, 0xC9],
    );
}

#[test]
fn fixed_data_width_and_address_override_are_independent() {
    // opsize 的字节数不能直接和 PhysReg 的位数比较；窄地址不改变数据宽度。
    check("fixed A, [B]", &[0x41, 0x8D, 0x09]);
    check("fixed A, [b]", &[0x67, 0x41, 0x8D, 0x09]);
    assert!(target::assemble("fixed a, [B]").is_err());
    assert!(target::assemble("fixed A, [byteA]").is_err());
    assert!(
        target::encode(&target::Inst::Fixed {
            dst: target::Reg::a,
            address: target::Reg::B,
        })
        .is_err()
    );
}

#[test]
fn sib_and_vex_index_extension_use_the_address_slot_table() {
    check(
        "vload V0, [a+b*4+16]",
        &[0x67, 0xC4, 0xA1, 0x78, 0x10, 0x4C, 0x8D, 0x10],
    );
    check("load B, [A+B*4+16]", &[0x46, 0x8B, 0x4C, 0x8D, 0x10]);
    check("load A, [A]", &[0x8B, 0x4D, 0]);
    check("load A, [D+C*2]", &[0x42, 0x8B, 0x0C, 0x64]);
    check(
        "vload V0, [A+B*4+16]",
        &[0xC4, 0xA1, 0x78, 0x10, 0x4C, 0x8D, 0x10],
    );
    assert!(target::assemble("load A, [E]").is_err());
    let invalid_index = target::assemble("load A, [A+D*2]").unwrap();
    assert!(target::encode(&invalid_index).is_err());
    let mixed_address = target::assemble("load A, [A+b*2]").unwrap();
    assert!(target::encode(&mixed_address).is_err());
}

#[test]
fn decoding_holes_try_other_candidates_without_fabricating_registers() {
    check("fallback C", &[0x52]);
    for code in [0x50u8, 0x53, 0x54, 0x55, 0x56, 0x57] {
        assert!(target::decode(&[code]).is_none());
    }
    // reg 字段存在，SIB 的索引编码 3 未声明；不能解成身份 3 或静默丢索引。
    assert!(target::decode(&[0x8B, 0x4C, 0x1D, 0]).is_none());
}

#[test]
fn memory_sources_and_trailing_immediates_follow_the_complete_address() {
    for (text, bytes) in [
        (
            "vmem V0, V2, [A+B*4+16], 7",
            vec![0xC4, 0xA1, 0x68, 0x59, 0x4C, 0x8D, 0x10, 7],
        ),
        (
            "wmem Z0, Z2, [A+B*4+16], Mask, 7",
            vec![0x62, 0xA1, 0x6C, 0x43, 0x59, 0x4C, 0x8D, 0x10, 7],
        ),
        (
            "memimm [A+B*4+16], 7",
            vec![0x42, 0x80, 0x4C, 0x8D, 0x10, 7],
        ),
    ] {
        check(text, &bytes);
        for end in 0..bytes.len() {
            assert!(
                target::decode(&bytes[..end]).is_none(),
                "{text}: truncated at {end}"
            );
        }
    }
}
