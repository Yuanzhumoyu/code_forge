//! 原始32/64位与大小端展开目录；非法输家输入不能因被选择丢弃而跳过校验。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection};
mod macho_unwind_validation {
    pub mod raw;
}
use macho_unwind_validation::raw::{
    eh_fixture, fixture, integer, overlap_compact, pointer_values, with_inner_symbol,
};

#[test]
fn original_compact_relocation_overlaps_cannot_be_erased_by_normalization() {
    let good = fixture(Endianness::Little, true, true);
    let target = TargetConfig::from_object(&good.bytes).unwrap();
    let bytes = overlap_compact(&good);
    let before = bytes.clone();
    assert!(
        compose_objects(&target, &[&good.bytes, &bytes])
            .unwrap_err()
            .to_string()
            .contains("overlapping")
    );
    assert_eq!(bytes, before);
    // 第一条的地址原本会被 normalization 重写，不能因此绕过原始种类／宽度校验。
    for flags in [(1 << 28) | (3 << 25) | 1, (1 << 25) | 1] {
        let mut bytes = good.bytes.clone();
        integer(
            &mut bytes,
            good.frame + 32 + 4,
            4,
            flags,
            Endianness::Little,
        );
        assert!(compose_objects(&target, &[&good.bytes, &bytes]).is_err());
    }
}

#[test]
fn truncated_cfi_operands_and_context_dependent_expression_references_are_rejected() {
    let good = fixture(Endianness::Little, true, false);
    let target = TargetConfig::from_object(&good.bytes).unwrap();
    let cfi = good.fde + 25;
    for payload in [
        vec![1, 0, 0],
        vec![0x10, 1, 2],
        vec![0x0f, 1, 0x9a],
        vec![0x0f, 1, 0xa1],
        vec![0x17],
    ] {
        let mut bytes = good.bytes.clone();
        bytes[cfi..cfi + 3].fill(0);
        bytes[cfi..cfi + payload.len()].copy_from_slice(&payload);
        let before = bytes.clone();
        assert!(compose_objects(&target, &[&good.bytes, &bytes]).is_err());
        assert_eq!(bytes, before);
    }
}

#[test]
fn dwarf64_lengths_cie_distances_and_version4_address_models_survive_recomposition() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let width = if is_64 { 8 } else { 4 };
            let cie_size = 36;
            let fde_size = 24 + 2 * width;
            let mut data = vec![0; cie_size + 3 * fde_size];
            integer(&mut data, 0, 4, u64::from(u32::MAX), endian);
            integer(&mut data, 4, 8, (cie_size - 12) as u64, endian);
            data[20..32].copy_from_slice(&[
                4,
                b'z',
                b'R',
                0,
                width as u8,
                0,
                1,
                0x78,
                16,
                1,
                0x10,
                0,
            ]);
            for (index, owner) in [0i64, 16, 32].into_iter().enumerate() {
                let start = cie_size + index * fde_size;
                integer(&mut data, start, 4, u64::from(u32::MAX), endian);
                integer(&mut data, start + 4, 8, (fde_size - 12) as u64, endian);
                integer(&mut data, start + 12, 8, (start + 12) as u64, endian);
                integer(
                    &mut data,
                    start + 20,
                    width,
                    (owner - 48 - start as i64 - 20) as u64,
                    endian,
                );
                integer(&mut data, start + 20 + width, width, 16, endian);
            }
            let input = eh_fixture(endian, is_64, data, cie_size);
            let mut second = with_inner_symbol(&input, endian, is_64);
            // 名字偏移从追加局部符号前的字符串表定位，追加目录不改变原始字符串索引。
            let names = second.len() - 22;
            second[names + 6..names + 10].copy_from_slice(b"next");
            second[names + 11..names + 15].copy_from_slice(b"lead");
            let target = TargetConfig::from_object(&input.bytes).unwrap();
            let mut output = compose_objects(&target, &[&input.bytes, &second]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                let sections: Vec<_> = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__eh_frame")
                    .collect();
                assert_eq!(
                    file.sections()
                        .filter(|s| s.name().unwrap() == "__text")
                        .map(|s| s.size())
                        .sum::<u64>(),
                    80,
                    "中间弱函数的普通局部标签不能让部分输家代码继续存活"
                );
                assert_eq!(
                    sections.iter().map(|s| s.size()).collect::<Vec<_>>(),
                    vec![
                        (cie_size + 3 * fde_size) as u64,
                        (cie_size + 2 * fde_size) as u64
                    ]
                );
                let offset = cie_size + 12;
                // CIE 距离使用DWARF64的8字节字段，与32位目标指针宽度独立。
                let values = pointer_values(&output, "__eh_frame", &[(offset, 8, true)]);
                for (index, section) in sections.iter().enumerate() {
                    // 辅助求值返回PC+字段；CIE字段是PC-CIE，因此反向恢复CIE地址。
                    assert_eq!(
                        2 * (section.address() + offset as u64) - values[index][0],
                        section.address()
                    );
                }
                output = compose_objects(&target, &[&output]).unwrap();
            }
            for (offset, value) in [(input.frame + 24, 3), (input.frame + 25, 1)] {
                let mut bad = input.bytes.clone();
                bad[offset] = value;
                assert!(compose_objects(&target, &[&input.bytes, &bad]).is_err());
            }
        }
    }
}

#[test]
fn cfi_set_loc_and_expression_addresses_move_without_changing_register_rules() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let width = if is_64 { 8 } else { 4 };
            let cfi_size = 1usize + width + 4 + width + 1 + 5 + width;
            let fde_size = (9 + 2 * width + cfi_size).next_multiple_of(4);
            let mut data = vec![0; 24 + 3 * fde_size];
            integer(&mut data, 0, 4, 20, endian);
            data[8..18].copy_from_slice(&[1, b'z', b'R', 0, 1, 0x78, 16, 1, 0x10, 0]);
            for (index, owner) in [0i64, 16, 32].into_iter().enumerate() {
                let start = 24 + index * fde_size;
                integer(&mut data, start, 4, (fde_size - 4) as u64, endian);
                integer(&mut data, start + 4, 4, (start + 4) as u64, endian);
                integer(
                    &mut data,
                    start + 8,
                    width,
                    (owner - 48 - start as i64 - 8) as u64,
                    endian,
                );
                integer(&mut data, start + 8 + width, width, 16, endian);
                let cfi = start + 9 + 2 * width;
                data[cfi] = 1; // DW_CFA_set_loc
                integer(&mut data, cfi + 1, width, (owner + 2) as u64, endian);
                let expr = cfi + 1 + width;
                data[expr..expr + 4].copy_from_slice(&[0x10, 37, (width + 2) as u8, 3]);
                integer(&mut data, expr + 4, width, (owner + 3) as u64, endian);
                data[expr + 4 + width] = 0x9f;
                let opaque = expr + 5 + width;
                data[opaque..opaque + 5].copy_from_slice(&[
                    0x0f,
                    (width + 3) as u8,
                    0x9e,
                    (width + 1) as u8,
                    3,
                ]);
                // implicit_value 的字节不是 DW_OP_addr，不能扫描到0x03就重写其后的数字。
                integer(&mut data, opaque + 5, width, 0x1234, endian);
            }
            let input = eh_fixture(endian, is_64, data, 24);
            let mut second = input.bytes.clone();
            let names = second.len() - 16;
            second[names + 6..names + 10].copy_from_slice(b"next");
            second[names + 11..names + 15].copy_from_slice(b"lead");
            let target = TargetConfig::from_object(&input.bytes).unwrap();
            let mut output = compose_objects(&target, &[&input.bytes, &second]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                let texts: Vec<_> = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__text")
                    .collect();
                assert_eq!(
                    texts.iter().map(|s| s.size()).collect::<Vec<_>>(),
                    vec![48, 32]
                );
                // 第二份中间弱函数被丢弃，其后的FDE及两个地址字段都跟随新的位置。
                for (index, owners) in [vec![0, 16, 32], vec![0, 16]].into_iter().enumerate() {
                    let cfi = 24 + 9 + 2 * width;
                    let fields: Vec<_> = (0..owners.len())
                        .flat_map(|record| {
                            [
                                (cfi + record * fde_size + 1, width, false),
                                (cfi + record * fde_size + width + 5, width, false),
                            ]
                        })
                        .collect();
                    let pointers = pointer_values(&output, "__eh_frame", &fields);
                    let expected: Vec<_> = owners
                        .into_iter()
                        .flat_map(|owner| {
                            [
                                texts[index].address() + owner + 2,
                                texts[index].address() + owner + 3,
                            ]
                        })
                        .collect();
                    assert_eq!(pointers[index], expected);
                }
                for section in file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__eh_frame")
                {
                    let data = section.data().unwrap();
                    for start in (24..data.len()).step_by(fde_size) {
                        let expr = start + 10 + 3 * width;
                        assert_eq!(&data[expr..expr + 4], &[0x10, 37, (width + 2) as u8, 3]);
                        let opaque = expr + 5 + width;
                        assert_eq!(
                            &data[opaque..opaque + 5],
                            &[0x0f, (width + 3) as u8, 0x9e, (width + 1) as u8, 3]
                        );
                        let mut expected = vec![0; width];
                        integer(&mut expected, 0, width, 0x1234, endian);
                        assert_eq!(&data[opaque + 5..opaque + 5 + width], expected);
                    }
                }
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn implicit_compact_addresses_follow_each_input_after_layout_moves() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let width = if is_64 { 8 } else { 4 };
            let mut first = fixture(endian, is_64, true);
            // 删除唯一的地址重定位，模拟 ld -r 已将地址解析进字段的输入。
            let header = if is_64 { 32 } else { 28 };
            let segment = if is_64 { 72 } else { 56 };
            let section = if is_64 { 80 } else { 68 };
            integer(
                &mut first.bytes,
                header + segment + section + 44 + 2 * width,
                4,
                0,
                endian,
            );
            integer(&mut first.bytes, first.frame + width + 8, width, 8, endian);
            // 表位于函数atom内部；真实LSDA头避免把任意四字节误当成可移动地址。
            first.bytes[first.frame - 4..first.frame].copy_from_slice(&[255, 255, 1, 0]);
            integer(
                &mut first.bytes,
                first.frame + 2 * width + 8,
                width,
                12,
                endian,
            );
            let mut second = first.bytes.clone();
            let names = second.len() - 6;
            second[names + 1..names + 5].copy_from_slice(b"next");
            let target = TargetConfig::from_object(&first.bytes).unwrap();
            let mut output = compose_objects(&target, &[&first.bytes, &second]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                let expected: Vec<_> = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__text")
                    .map(|s| vec![s.address(), s.address() + 8, s.address() + 12])
                    .collect();
                assert_eq!(
                    pointer_values(
                        &output,
                        "__compact_unwind",
                        &[
                            (0, width, false),
                            (width + 8, width, false),
                            (2 * width + 8, width, false),
                        ]
                    ),
                    expected,
                    "所有绝对地址必须按所属输入重基址"
                );
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn implicit_personality_follows_cie_without_creating_new_function_atoms() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let width = if is_64 { 8 } else { 4 };
            let cie_size = (19usize + width).next_multiple_of(4);
            let fde_size = 12 + 2 * width;
            let mut data = vec![0; cie_size + 3 * fde_size];
            integer(&mut data, 0, 4, (cie_size - 4) as u64, endian);
            data[8..18].copy_from_slice(&[
                1,
                b'z',
                b'P',
                b'R',
                0,
                1,
                0x78,
                16,
                (width + 2) as u8,
                0x10,
            ]);
            // personality 位于前一个函数内部8；中间弱函数丢弃只移动CIE，不移动这个地址。
            integer(&mut data, 18, width, (-58i64) as u64, endian);
            data[18 + width] = 0x10;
            for (index, owner) in [0i64, 16, 32].into_iter().enumerate() {
                let start = cie_size + index * fde_size;
                integer(&mut data, start, 4, (fde_size - 4) as u64, endian);
                integer(&mut data, start + 4, 4, (start + 4) as u64, endian);
                integer(
                    &mut data,
                    start + 8,
                    width,
                    (owner - 48 - start as i64 - 8) as u64,
                    endian,
                );
                integer(&mut data, start + 8 + width, width, 16, endian);
            }
            let input = eh_fixture(endian, is_64, data, cie_size);
            let mut second = input.bytes.clone();
            let names = second.len() - 16;
            second[names + 6..names + 10].copy_from_slice(b"next");
            second[names + 11..names + 15].copy_from_slice(b"lead");
            let target = TargetConfig::from_object(&input.bytes).unwrap();
            let mut output = compose_objects(&target, &[&input.bytes, &second]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                assert_eq!(
                    file.sections()
                        .filter(|s| s.name().unwrap() == "__text")
                        .map(|s| s.size())
                        .sum::<u64>(),
                    80,
                    "地址锚点不能把完整弱函数拆成不同的选择单元"
                );
                let expected = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__text" && s.size() != 0)
                    .map(|s| vec![s.address() + 8])
                    .collect::<Vec<_>>();
                assert_eq!(
                    pointer_values(&output, "__eh_frame", &[(18, width, true)]),
                    expected,
                    "存活CIE的隐式personality必须随布局移动"
                );
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn raw_container_matrix_selects_only_the_winning_functions_unwind_records() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            for compact in [false, true] {
                let input = fixture(endian, is_64, compact);
                let target = TargetConfig::from_object(&input.bytes).unwrap();
                let output = compose_objects(&target, &[&input.bytes, &input.bytes]).unwrap();
                let output = compose_objects(&target, &[&output]).unwrap();
                let file = object::File::parse(output.as_slice()).unwrap();
                let size: u64 = file
                    .sections()
                    .filter(|s| {
                        s.name().unwrap()
                            == if compact {
                                "__compact_unwind"
                            } else {
                                "__eh_frame"
                            }
                    })
                    .map(|s| s.size())
                    .sum();
                assert_eq!(
                    size,
                    if compact {
                        if is_64 { 32 } else { 20 }
                    } else {
                        if is_64 { 52 } else { 44 }
                    }
                );
                assert_eq!(
                    file.sections()
                        .filter(|s| s.name().unwrap() == "__text")
                        .map(|s| s.size())
                        .sum::<u64>(),
                    16
                );
            }
        }
    }
}

#[test]
fn malformed_losing_eh_lengths_cie_targets_and_augmentations_are_transactional_errors() {
    let good = fixture(Endianness::Little, true, false);
    let target = TargetConfig::from_object(&good.bytes).unwrap();
    for (offset, width, value) in [
        (good.frame, 4, 0xffff),
        (good.fde + 4, 4, 27),
        (good.frame + 8, 1, 2),
        (good.frame + 16, 1, 0x11),
    ] {
        let mut bytes = good.bytes.clone();
        integer(&mut bytes, offset, width, value, Endianness::Little);
        let before = bytes.clone();
        assert!(compose_objects(&target, &[&good.bytes, &bytes]).is_err());
        assert_eq!(bytes, before);
    }
}

#[test]
fn malformed_compact_record_size_and_target_are_rejected_before_selection() {
    let good = fixture(Endianness::Little, true, true);
    let target = TargetConfig::from_object(&good.bytes).unwrap();
    let mut bad = good.bytes.clone();
    integer(&mut bad, good.frame, 8, 0xffff, Endianness::Little);
    assert!(compose_objects(&target, &[&good.bytes, &bad]).is_err());
    // 第二个段头的size从32改成31，完整固定记录被截断，输入仍保持只读。
    let second_section = 32 + 72 + 80;
    bad = good.bytes.clone();
    integer(&mut bad, second_section + 40, 8, 31, Endianness::Little);
    let before = bad.clone();
    assert!(
        compose_objects(&target, &[&good.bytes, &bad])
            .unwrap_err()
            .to_string()
            .contains("compact unwind record")
    );
    assert_eq!(bad, before);
}
