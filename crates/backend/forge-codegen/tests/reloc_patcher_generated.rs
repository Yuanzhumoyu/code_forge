//! 独立机器码期待值验证 S+A-P、散布位段和指令别名；不复用生成器解码器自证。
use forge_codegen::arm64::RelocPatcherImpl as Arm64;
use forge_codegen::machine::reloc_patcher::apply_relocation;
use forge_codegen::riscv64::RelocPatcherImpl as Riscv;
use forge_codegen::{RelocKind, RelocPatcher, Relocation, SymbolRef};
use forge_ir::Endianness;
include!("isa/declarations/reloc_patcher_generated.rs");

fn patch(
    patcher: &dyn RelocPatcher,
    word: u32,
    name: &str,
    kind: RelocKind,
    target: u64,
    site: u64,
    addend: i64,
) -> Result<u32, forge_ir::IrError> {
    let mut code = word.to_le_bytes();
    let before = code;
    let reloc = Relocation {
        endian: forge_ir::Endianness::Little,
        offset: 0,
        kind,
        reloc: name.into(),
        symbol: SymbolRef::named("target"),
        addend,
    };
    let result = apply_relocation(&mut code, &reloc, target, site, Some(patcher));
    if result.is_err() {
        assert_eq!(code, before, "失败不能改动原字节");
    }
    result.map(|()| u32::from_le_bytes(code))
}

#[test]
fn riscv_scattered_fields_and_addend_are_exact() {
    let rel = RelocKind::relative(4, 0);
    assert_eq!(
        patch(&Riscv, 0x0000006f, "", rel, 0x1000, 0, 0).unwrap(),
        0x0000106f
    );
    assert_eq!(
        patch(&Riscv, 0xfffff0ef, "jal", rel, 0x80000030, 0x80000088, 0).unwrap(),
        0xfa9ff0ef
    );
    assert_eq!(
        patch(&Riscv, 0x00000063, "", rel, 0x24, 0, 0).unwrap(),
        0x02000263
    );
    assert_eq!(
        patch(&Riscv, 0x00000017, "pcrel_hi", rel, 0x1234, 0, 0).unwrap(),
        0x00001017
    );
    // A=4 只加一次；立即数为 0 时反解会命中 MOV/NOP 别名，位段语义仍必须存在。
    for word in [0xfff50513, 0x00050513] {
        assert_eq!(
            patch(&Riscv, word, "pcrel_lo", rel, 0x1334, 0x100, 4).unwrap(),
            0x23850513
        );
        assert_eq!(
            patch(&Riscv, word, "pcrel_lo", rel, 0x1334, 0x100, 4096).unwrap(),
            0x23450513
        );
    }
}

#[test]
fn riscv_pc_relative_high_low_pair_preserves_negative_distances_and_carry() {
    let base = 1u64 << 40;
    let relative = RelocKind::relative(4, 0);
    // 独立的 AUIPC a0 / ADDI a0,a0 机器码：跨越低 12 位符号边界时，高位需进位。
    // 负位移来自真实代码和数据映射的相对位置，不能按宿主映射顺序假定其为正。
    for (distance, high, low) in [
        (-4096i64, 0xffff_f517, 0x0005_0513),
        (-2049, 0xffff_f517, 0x7ff5_0513),
        (-2048, 0x0000_0517, 0x8005_0513),
        (-1, 0x0000_0517, 0xfff5_0513),
        (2047, 0x0000_0517, 0x7ff5_0513),
        (2048, 0x0000_1517, 0x8005_0513),
    ] {
        for addend in [-257, 0, 257] {
            let target =
                u64::try_from(i128::from(base) + i128::from(distance) - i128::from(addend))
                    .unwrap();
            assert_eq!(
                patch(
                    &Riscv,
                    0x0000_0517,
                    "pcrel_hi",
                    relative,
                    target,
                    base,
                    addend
                )
                .unwrap(),
                high
            );
            // ADDI 的 PC 在 AUIPC 后 4 字节；发射器将谱面 addend=4 写入记录，
            // 此处直接构造记录，因此也显式包含该补偿，补丁器不会再加一次。
            assert_eq!(
                patch(
                    &Riscv,
                    0x0005_0513,
                    "pcrel_lo",
                    relative,
                    target,
                    base + 4,
                    addend + 4
                )
                .unwrap(),
                low
            );
        }
    }
}

#[test]
fn riscv_long_call_pair_crosses_jal_range_in_both_directions() {
    // 独立 AUIPC ra / JALR ra,ra 字节期待；±2 MiB 均超出 JAL，低位边界还需高位进位。
    let base = 0x4000_0000u64;
    let relative = RelocKind::relative(4, 0);
    for (distance, high, low) in [
        (2_099_200i64, 0x0020_1097, 0x8000_80e7),
        (-2_099_200, 0xffe0_0097, 0x8000_80e7),
    ] {
        let target = u64::try_from(i128::from(base) + i128::from(distance)).unwrap();
        for patcher in [
            &Riscv as &dyn RelocPatcher,
            &forge_codegen::riscv32::RelocPatcherImpl,
        ] {
            assert_eq!(
                patch(patcher, 0x0000_0097, "pcrel_hi", relative, target, base, 0).unwrap(),
                high
            );
            assert_eq!(
                patch(
                    patcher,
                    0x0000_80e7,
                    "pcrel_lo",
                    relative,
                    target,
                    base + 4,
                    4
                )
                .unwrap(),
                low
            );
            assert!(patch(patcher, 0x0000_00ef, "jal", relative, target, base, 0).is_err());
        }
    }
}

#[test]
fn riscv_pc_relative_high_field_checks_signed_boundaries_without_truncation() {
    let base = 1u64 << 40;
    let relative = RelocKind::relative(4, 0);
    // RV64 AUIPC 将 U 型立即数作为有符号的 32 位值使用；低 12 位进位后，
    // 高 20 位必须仍落在 [-524288, 524287]，不能掩码后接受越界地址。
    for (distance, expected) in [
        (-2_147_485_696i64, 0x8000_0517),
        (2_147_481_599, 0x7fff_f517),
    ] {
        let target = u64::try_from(i128::from(base) + i128::from(distance)).unwrap();
        assert_eq!(
            patch(&Riscv, 0x0000_0517, "pcrel_hi", relative, target, base, 0).unwrap(),
            expected
        );
    }
    for distance in [-2_147_485_697i64, 2_147_481_600] {
        let target = u64::try_from(i128::from(base) + i128::from(distance)).unwrap();
        assert!(patch(&Riscv, 0x0000_0517, "pcrel_hi", relative, target, base, 0).is_err());
    }
}

#[test]
fn arm64_relative_and_absolute_fields_preserve_other_bits() {
    let rel = RelocKind::relative(4, 0);
    for word in [0x14000000, 0x17fffffd] {
        assert_eq!(patch(&Arm64, word, "", rel, 8, 0, 0).unwrap(), 0x14000002);
    }
    assert_eq!(
        patch(&Arm64, 0x54000000, "", rel, 12, 0, 0).unwrap(),
        0x54000060
    );
    assert_eq!(
        patch(&Arm64, 0xb4000000, "", rel, 12, 0, 0).unwrap(),
        0xb4000060
    );
    // 超过 i64::MAX 的绝对地址仍保留完整 64 位，A=1 使最低分片进位。
    for (name, shift, expected) in [
        ("abs_g0", 0, 0u32),
        ("abs_g1", 16, 0x5679),
        ("abs_g2", 32, 0x1234),
        ("abs_g3", 48, 0xfedc),
    ] {
        let word = 0xf2800003 | ((shift / 16) << 21) | 0x001fffe0;
        let result = patch(
            &Arm64,
            word,
            name,
            RelocKind::absolute(4),
            0xfedc12345678ffff,
            0,
            1,
        )
        .unwrap();
        assert_eq!(result, (word & !0x001fffe0) | (expected << 5));
    }
}

#[test]
fn invalid_values_and_semantics_fail_without_writing() {
    let rel = RelocKind::relative(4, 0);
    for (patcher, word, target) in [
        (&Arm64 as &dyn RelocPatcher, 0x14000000, 3),
        (&Arm64, 0x14000000, 1 << 27),
        (&Riscv, 0x0000006f, 3),
        (&Riscv, 0x0000006f, 1 << 20),
        (&Riscv, 0x00000063, 1 << 12),
    ] {
        assert!(patch(patcher, word, "", rel, target, 0, 0).is_err());
    }
    assert!(patch(&Riscv, 0x6f, "", RelocKind::ABS4, 0, 0, 0).is_err());
    assert!(patch(&Arm64, 0x94000000, "unknown", rel, 8, 0, 0).is_err());
    assert!(
        patch(
            &Arm64,
            0x94000000,
            "call26",
            RelocKind::relative(3, 0),
            8,
            0,
            0
        )
        .is_err()
    );
    assert!(patch(&Riscv, 0x6f, "", rel, u64::MAX, 0, i64::MAX).is_err());
    assert!(
        patch(
            &Arm64,
            0xf2800000,
            "abs_g0",
            RelocKind::ABS4,
            u64::MAX,
            0,
            1
        )
        .is_err()
    );
    assert!(patch(&Arm64, 0xf2800000, "abs_g0", RelocKind::ABS4, 0, 0, -1).is_err());
}

#[test]
fn branch_boundaries_preserve_opcode_and_reject_the_first_invalid_distance() {
    let base = 1u64 << 40;
    let relative = RelocKind::relative(4, 0);
    // 独立编码边界：最小负位移、最大正位移及完整 opcode，未复用生成器位段表。
    for (patcher, word, minimum, maximum, min_word, max_word, unit) in [
        (
            &Arm64 as &dyn RelocPatcher,
            0x1400_0000,
            -(1i64 << 27),
            (1i64 << 27) - 4,
            0x1600_0000,
            0x15ff_ffff,
            4,
        ),
        (
            &Arm64,
            0x5400_0001,
            -(1 << 20),
            (1 << 20) - 4,
            0x5480_0001,
            0x547f_ffe1,
            4,
        ),
        (
            &Riscv,
            0x0000_006f,
            -(1 << 20),
            (1 << 20) - 2,
            0x8000_006f,
            0x7fff_f06f,
            2,
        ),
        (
            &Riscv,
            0x0000_0063,
            -(1 << 12),
            (1 << 12) - 2,
            0x8000_0063,
            0x7e00_0fe3,
            2,
        ),
    ] {
        for addend in [-257, 0, 257] {
            let target = |distance: i64| {
                u64::try_from(i128::from(base) + i128::from(distance) - i128::from(addend)).unwrap()
            };
            assert_eq!(
                patch(patcher, word, "", relative, target(minimum), base, addend).unwrap(),
                min_word
            );
            assert_eq!(
                patch(patcher, word, "", relative, target(maximum), base, addend).unwrap(),
                max_word
            );
            for distance in [minimum - unit, maximum + unit, maximum - 1] {
                assert!(
                    patch(patcher, word, "", relative, target(distance), base, addend).is_err()
                );
            }
        }
    }
}

#[test]
fn external_big_endian_branch_ranges_do_not_inherit_pointer_or_host_width() {
    let base = 1u64 << 40;
    for (patcher, name, original, minimum, maximum, min_bytes, max_bytes, addend) in [
        (
            &label32::RelocPatcherImpl as &dyn RelocPatcher,
            "",
            vec![1, 0],
            -256,
            254,
            vec![1, 0x80],
            vec![1, 0x7f],
            0,
        ),
        (
            &label100::RelocPatcherImpl,
            "branch",
            vec![0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            -65536,
            65534,
            vec![0, 0x10, 0, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            vec![0, 0x10, 0, 0x7f, 0xff, 0, 0, 0, 0, 0, 0, 0, 0],
            257,
        ),
    ] {
        for (distance, expected) in [(minimum, min_bytes), (maximum, max_bytes)] {
            let mut code = original.clone();
            let relocation = Relocation {
                offset: 0,
                kind: RelocKind::relative(code.len() as u32, 0),
                endian: Endianness::Big,
                reloc: name.into(),
                symbol: SymbolRef::named("external"),
                addend,
            };
            let target =
                u64::try_from(i128::from(base) + i128::from(distance) - i128::from(addend))
                    .unwrap();
            apply_relocation(&mut code, &relocation, target, base, Some(patcher)).unwrap();
            assert_eq!(code, expected);
        }
        for distance in [minimum - 2, maximum + 2, maximum - 1] {
            let mut code = original.clone();
            let relocation = Relocation {
                offset: 0,
                kind: RelocKind::relative(code.len() as u32, 0),
                endian: Endianness::Big,
                reloc: name.into(),
                symbol: SymbolRef::named("external"),
                addend,
            };
            let target =
                u64::try_from(i128::from(base) + i128::from(distance) - i128::from(addend))
                    .unwrap();
            assert!(apply_relocation(&mut code, &relocation, target, base, Some(patcher)).is_err());
            assert_eq!(code, original);
        }
    }
}

#[test]
fn relative_integer_boundaries_keep_sentinels_and_the_pc_adjustment() {
    let base = (1u64 << 40) + 13;
    for endian in [Endianness::Little, Endianness::Big] {
        for addend in [-257, 0, 257] {
            let relocation = Relocation {
                offset: 3,
                kind: RelocKind::relative(4, -4),
                endian,
                reloc: Default::default(),
                symbol: SymbolRef::named("external"),
                addend,
            };
            let target = |distance: i128| {
                u64::try_from(i128::from(base) + 3 + 4 + distance - i128::from(addend)).unwrap()
            };
            for distance in [i32::MIN, i32::MAX] {
                let mut code = [0xa5; 12];
                apply_relocation(&mut code, &relocation, target(distance.into()), base, None)
                    .unwrap();
                let bytes = if endian == Endianness::Little {
                    distance.to_le_bytes()
                } else {
                    distance.to_be_bytes()
                };
                assert_eq!(&code[3..7], &bytes);
                assert_eq!(&code[..3], &[0xa5; 3]);
                assert_eq!(&code[7..], &[0xa5; 5]);
            }
            for distance in [i128::from(i32::MIN) - 1, i128::from(i32::MAX) + 1] {
                let mut code = [0xa5; 12];
                assert!(
                    apply_relocation(&mut code, &relocation, target(distance), base, None).is_err()
                );
                assert_eq!(code, [0xa5; 12]);
            }
        }
    }
}

#[test]
fn generated_big_endian_labels_keep_pointer_and_instruction_widths_independent() {
    use forge_codegen::{AllocResult, CodeSink, TargetMachine};
    let tm = label32::TargetMachine::new();
    let mut sink = CodeSink::new(Endianness::Big);
    sink.set_patcher(tm.reloc_patcher().unwrap());
    tm.encoder()
        .encode(
            &label32::Inst::B { target: 0 },
            &AllocResult::new(),
            &mut sink,
        )
        .unwrap();
    sink.put_bytes(&[0; 2]);
    sink.bind_label(forge_ir::Block::new(0));
    let (code, relocs) = sink.finish().unwrap();
    assert!(relocs.is_empty());
    assert_eq!(&code[..2], &[1, 2]); // 4 字节位移 / unit 2。

    let tm = label100::TargetMachine::new();
    for target in [0, -1] {
        let mut sink = CodeSink::new(Endianness::Big);
        sink.set_patcher(tm.reloc_patcher().unwrap());
        let symbol = SymbolRef::Function(forge_ir::FuncRef::new(37));
        // 表键 -1 指向任意函数身份，不能从负键推回 FuncRef(0)。
        if target < 0 {
            assert!(
                tm.encoder()
                    .encode(
                        &label100::Inst::B { target },
                        &AllocResult::new(),
                        &mut sink
                    )
                    .is_err()
            );
            assert_eq!(sink.offset(), 0, "符号尚未交付时不能写入指令");
            sink.set_address_symbols(vec![symbol.clone()].into())
                .unwrap();
        }
        tm.encoder()
            .encode(
                &label100::Inst::B { target },
                &AllocResult::new(),
                &mut sink,
            )
            .unwrap();
        sink.bind_label(forge_ir::Block::new(0));
        let (mut code, relocs) = sink.finish().unwrap();
        if target < 0 {
            assert_eq!(relocs.len(), 1);
            assert_eq!(relocs[0].symbol, symbol);
            assert_eq!(relocs[0].addend, 257);
            apply_relocation(
                &mut code,
                &relocs[0],
                0x100d,
                0x1000,
                tm.reloc_patcher().as_deref(),
            )
            .unwrap();
        } else {
            assert!(relocs.is_empty());
        }
        // opcode bit92；(13+257)/2=135，写在 bit64..79。
        assert_eq!(code, [0, 0x10, 0, 0, 0x87, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}

#[test]
fn generated_encoder_rejects_conflicting_field_endianness_without_writing() {
    let mut code = 0x94000000u32.to_le_bytes();
    let before = code;
    let relocation = Relocation {
        offset: 0,
        kind: RelocKind::relative(4, 0),
        endian: Endianness::Big,
        reloc: "call26".into(),
        symbol: SymbolRef::named("callee"),
        addend: 0,
    };
    let error = apply_relocation(&mut code, &relocation, 8, 0, Some(&Arm64)).unwrap_err();
    assert!(error.to_string().contains("endianness mismatch"));
    assert_eq!(code, before);
}

#[test]
fn absolute_bitfield_without_explicit_width_uses_instruction_storage() {
    use forge_codegen::{AllocResult, CodeSink, TargetMachine};
    let tm = label100::TargetMachine::new();
    for immediate in [-1, 0x1234] {
        let mut sink = CodeSink::new(Endianness::Big);
        sink.set_address_symbols(vec![SymbolRef::named("address")].into())
            .unwrap();
        tm.encoder()
            .encode(
                &label100::Inst::Address { target: immediate },
                &AllocResult::new(),
                &mut sink,
            )
            .unwrap();
        let (mut code, relocs) = sink.finish().unwrap();
        if immediate < 0 {
            assert_eq!(relocs[0].kind, RelocKind::absolute(13));
            apply_relocation(
                &mut code,
                &relocs[0],
                0x1234,
                0,
                tm.reloc_patcher().as_deref(),
            )
            .unwrap();
        } else {
            assert!(relocs.is_empty());
        }
        assert_eq!(code, [0, 0x20, 0, 0x12, 0x34, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}

#[test]
fn generated_address_encoder_requires_the_delivered_symbol_before_writing() {
    use forge_codegen::{AllocResult, CodeSink, TargetMachine};
    use forge_ir::{FuncRef, GlobalId};
    let tm = label100::TargetMachine::new();
    let symbols = [
        SymbolRef::Global(GlobalId::new(0)),
        SymbolRef::Function(FuncRef::new(0)),
        SymbolRef::named("external-function"),
        SymbolRef::Runtime("runtime-function".into()),
    ];
    let mut sink = CodeSink::new(Endianness::Big);
    let inst = |target| label100::Inst::Address { target };
    assert!(
        tm.encoder()
            .encode(&inst(-1), &AllocResult::new(), &mut sink)
            .is_err()
    );
    assert!(sink.bytes().is_empty());
    sink.set_address_symbols(symbols.to_vec().into()).unwrap();
    sink.put1(0xab);
    let before = sink.bytes().to_vec();
    for invalid in [-5, i64::MIN] {
        assert!(
            tm.encoder()
                .encode(&inst(invalid), &AllocResult::new(), &mut sink)
                .is_err()
        );
        assert_eq!(sink.bytes(), before);
    }
    sink.transaction(|staged| {
        for token in [-1, -2, -3, -4] {
            tm.encoder()
                .encode(&inst(token), &AllocResult::new(), staged)?;
        }
        Ok::<_, forge_codegen::EncodeError>(())
    })
    .unwrap();
    let (bytes, relocations) = sink.finish().unwrap();
    assert_eq!(bytes.len(), 1 + 4 * 13);
    assert_eq!(
        relocations
            .iter()
            .map(|r| r.symbol.clone())
            .collect::<Vec<_>>(),
        symbols
    );
    assert_eq!(
        relocations.iter().map(|r| r.offset).collect::<Vec<_>>(),
        [1, 14, 27, 40]
    );
}
