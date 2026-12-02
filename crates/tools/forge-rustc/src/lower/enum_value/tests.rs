//! 在宿主上执行生产 IR，验证目标位宽语义；不代表这些目标已有原生 ABI 支持。
use super::*;

#[test]
fn direct_discriminant_conversion_preserves_signedness_and_target_type() {
    for pointer_bits in [8u16, 16, 32, 64] {
        for source_bits in [8u16, 16, 24, 32, 48, 64] {
            for result_bits in [8u16, 16, 24, 32, 48, 64] {
                for signed in [false, true] {
                    let types = TypeContext::new();
                    let source = types.int_ty(u32::from(source_bits));
                    let result = types.int_ty(u32::from(result_bits));
                    let mut b = FunctionBuilder::new(
                        "direct",
                        types,
                        FunctionSignature::new(&[(source, "tag")], &[result]),
                    );
                    b.set_data_layout(crate::types::data_layout_for(
                        pointer_bits,
                        Endianness::Big,
                        Mangling::Elf,
                    ));
                    let (entry, p) = b.create_entry_block();
                    b.switch_to_block(entry);
                    let value = cast_integer(&mut b, p[0], result, signed);
                    b.ret(&[value]);
                    let f = b.finish().unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    let mask = u64::MAX >> (64 - source_bits);
                    for raw in [0, 1, mask, mask >> 1, 1 << (source_bits - 1)] {
                        let expected = if signed {
                            (((raw << (64 - source_bits)) as i64) >> (64 - source_bits)) as u64
                        } else {
                            raw
                        } & (u64::MAX >> (64 - result_bits));
                        let (actual, _, _) =
                            crate::memory_runtime::tests::execute(&f, &[raw], &mut HashMap::new());
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }
}

/// 穷举 u8 niche 回绕区间，结果宽度与指针宽度独立；不能用 64 位减法代替。
#[test]
fn niche_decoder_wraps_in_tag_width_and_keeps_nonzero_first_variant() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for (start, first, last, untagged) in [(254u128, 3u32, 6u32, 1u32), (0, 5, 5, 0)] {
                let types = TypeContext::new();
                let result_ty = types.int_ty(u32::from(bits));
                let mut b = FunctionBuilder::new(
                    "niche",
                    types,
                    FunctionSignature::new(&[(TypeId::I8, "raw")], &[result_ty]),
                );
                b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                let value = decode_niche(&mut b, p[0], result_ty, start, first, last, untagged);
                b.ret(&[value]);
                let f = b.finish().unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                for raw in 0u64..=255 {
                    let (actual, _, _) =
                        crate::memory_runtime::tests::execute(&f, &[raw], &mut HashMap::new());
                    let relative = (raw as u8).wrapping_sub(start as u8) as u32;
                    let expected = if relative <= last - first {
                        relative + first
                    } else {
                        untagged
                    };
                    assert_eq!(
                        actual,
                        u64::from(expected),
                        "bits={bits}, raw={raw}, start={start}"
                    );
                }
            }
        }
    }
}
