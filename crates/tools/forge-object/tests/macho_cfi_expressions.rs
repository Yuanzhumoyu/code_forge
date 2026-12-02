//! DWARF 5 §6.4.2 的表达式边界：展开不能依赖 DIE、对象上下文或循环计算 CFA。
//! 原始载荷由独立容器夹具构造，覆盖 CIE／FDE、32／64 位和大小端。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection};

#[path = "macho_unwind_validation/raw.rs"]
#[allow(dead_code)]
mod raw;

fn leb(bytes: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn instruction(rule: u8, expression: &[u8]) -> Vec<u8> {
    let mut bytes = vec![rule];
    if rule != 0x0f {
        bytes.push(37);
    }
    leb(&mut bytes, expression.len());
    bytes.extend_from_slice(expression);
    bytes
}

fn fixture(
    endian: Endianness,
    is_64: bool,
    rule: u8,
    expression: &[u8],
    in_cie: bool,
) -> raw::Fixture {
    let width = if is_64 { 8 } else { 4 };
    let payload = instruction(rule, expression);
    let cie_size = (18 + if in_cie { payload.len() } else { 0 }).next_multiple_of(4);
    let fde_size = (9 + 2 * width + if in_cie { 0 } else { payload.len() }).next_multiple_of(4);
    let mut data = vec![0; cie_size + 3 * fde_size];
    raw::integer(&mut data, 0, 4, (cie_size - 4) as u64, endian);
    data[8..18].copy_from_slice(&[1, b'z', b'R', 0, 1, 0x78, 16, 1, 0x10, 0]);
    if in_cie {
        data[18..18 + payload.len()].copy_from_slice(&payload);
    }
    for (index, owner) in [0i64, 16, 32].into_iter().enumerate() {
        let start = cie_size + index * fde_size;
        raw::integer(&mut data, start, 4, (fde_size - 4) as u64, endian);
        raw::integer(&mut data, start + 4, 4, (start + 4) as u64, endian);
        raw::integer(
            &mut data,
            start + 8,
            width,
            (owner - 48 - start as i64 - 8) as u64,
            endian,
        );
        raw::integer(&mut data, start + 8 + width, width, 16, endian);
        // FDE 负例放在中间弱函数，后续测试检查被淘汰的定义也不能绕过输入校验。
        if !in_cie && index == 1 {
            let at = start + 9 + 2 * width;
            data[at..at + payload.len()].copy_from_slice(&payload);
        }
    }
    raw::eh_fixture(endian, is_64, data, cie_size)
}

#[test]
fn debug_section_and_circular_cfa_dependencies_are_rejected_in_every_expression_rule() {
    let forbidden: &[&[u8]] = &[
        &[0x98, 0, 0], // call2／call4／call_ref 引用其他调试段的表达式。
        &[0x99, 0, 0, 0, 0],
        &[0x9a, 0, 0, 0, 0],
        &[0xa1, 0], // addrx／constx 使用 debug_addr。
        &[0xa2, 0],
        &[0x91, 0],       // fbreg 需要 DW_AT_frame_base，而不是 CFI 的寄存器偏移。
        &[0x97],          // push_object_address 没有对应的对象上下文。
        &[0x9c],          // call_frame_cfa 在展开表达式中循环依赖当前 CFA。
        &[0xa4, 1, 1, 7], // const_type 引用类型 DIE。
        &[0xa5, 1, 1],    // regval_type。
        &[0xa6, 1, 1],    // deref_type。
        &[0xa7, 1, 1],    // xderef_type。
        &[0xa8, 0],       // 标准禁止 convert；零类型也不能绕过该上下文限制。
        &[0xa9, 0],       // reinterpret。
        &[0xf4, 1, 1, 7], // GNU 类型扩展具有相同的 DIE 依赖。
        &[0xf5, 1, 1],
        &[0xf6, 1, 1],
        &[0xf7, 0],
        &[0xf9, 0],
    ];
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            for rule in [0x0f, 0x10, 0x16] {
                for in_cie in [false, true] {
                    for expression in forbidden {
                        let input = fixture(endian, is_64, rule, expression, in_cie);
                        let target = TargetConfig::from_object(&input.bytes).unwrap();
                        let before = input.bytes.clone();
                        let Err(error) = compose_objects(&target, &[&input.bytes]) else {
                            panic!("未拒绝表达式：{expression:?}，rule={rule:x}，CIE={in_cie}");
                        };
                        assert!(
                            error
                                .to_string()
                                .contains("context-dependent CFI expression")
                        );
                        assert_eq!(input.bytes, before);
                    }
                }
            }
        }
    }
}

#[test]
fn entry_value_blocks_and_discarded_weak_frames_cannot_hide_forbidden_dependencies() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            for opcode in [0xa3, 0xf3] {
                let good = fixture(endian, is_64, 0x0f, &[0x30], false);
                let mut bad = fixture(endian, is_64, 0x0f, &[opcode, 1, 0x9c], false);
                let names = bad.bytes.len() - 16;
                bad.bytes[names + 6..names + 10].copy_from_slice(b"next");
                bad.bytes[names + 11..names + 15].copy_from_slice(b"lead");
                let before = bad.bytes.clone();
                let target = TargetConfig::from_object(&good.bytes).unwrap();
                let Err(error) = compose_objects(&target, &[&good.bytes, &bad.bytes]) else {
                    panic!("被淘汰的弱帧放行了嵌套 CFA 依赖：{opcode:x}");
                };
                assert!(
                    error
                        .to_string()
                        .contains("context-dependent CFI expression")
                );
                assert_eq!(bad.bytes, before);
            }
        }
    }
}

#[test]
fn self_contained_register_arithmetic_and_opaque_values_remain_unchanged() {
    // breg、普通算术及 implicit_value 不需要 debug_info；不把常量中的操作码当指令。
    let expression = [0x70, 0, 0x23, 7, 0x9e, 4, 0xa8, 0x9c, 0x97, 0x91, 0x9f];
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            for rule in [0x0f, 0x10, 0x16] {
                for in_cie in [false, true] {
                    let input = fixture(endian, is_64, rule, &expression, in_cie);
                    let target = TargetConfig::from_object(&input.bytes).unwrap();
                    let mut output = compose_objects(&target, &[&input.bytes]).unwrap();
                    for _ in 0..2 {
                        let file = object::File::parse(output.as_slice()).unwrap();
                        let frame = file
                            .sections()
                            .find(|s| s.name().unwrap() == "__eh_frame")
                            .unwrap();
                        assert!(
                            frame
                                .data()
                                .unwrap()
                                .windows(expression.len())
                                .any(|bytes| bytes == expression)
                        );
                        let bytes: [u8; 4] = frame.data().unwrap()[..4].try_into().unwrap();
                        let cie_size = 4 + if endian == Endianness::Little {
                            u32::from_le_bytes(bytes)
                        } else {
                            u32::from_be_bytes(bytes)
                        } as usize;
                        let width = if is_64 { 8 } else { 4 };
                        let text = file
                            .sections()
                            .find(|s| s.name().unwrap() == "__text")
                            .unwrap();
                        assert_eq!(
                            raw::pointer_values(
                                &output,
                                "__eh_frame",
                                &[(cie_size + 8, width, true)]
                            ),
                            vec![vec![text.address()]]
                        );
                        output = compose_objects(&target, &[&output]).unwrap();
                    }
                }
            }
        }
    }
}
