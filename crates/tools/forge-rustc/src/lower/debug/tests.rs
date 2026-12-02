use super::*;

#[test]
fn debug_integer_bytes_cover_full_scalar_widths_and_both_target_orders() {
    let pattern =
        u128::from_le_bytes([1, 3, 7, 11, 19, 23, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71]);
    for width in 1..=16 {
        let value = if width == 16 {
            pattern
        } else {
            pattern & ((1u128 << (width * 8)) - 1)
        };
        let little = integer_bytes(value, width, rustc_abi::Endian::Little).unwrap();
        let big = integer_bytes(value, width, rustc_abi::Endian::Big).unwrap();
        assert_eq!(little, pattern.to_le_bytes()[..width as usize]);
        assert_eq!(big, little.into_iter().rev().collect::<Vec<_>>());
    }
    assert!(integer_bytes(256, 1, rustc_abi::Endian::Little).is_err());
    assert!(integer_bytes(0, 17, rustc_abi::Endian::Big).is_err());
    assert!(
        integer_bytes(0, 0, rustc_abi::Endian::Little)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn debug_pointer_offsets_are_sign_extended_from_the_actual_carrier() {
    for width in 1..=8 {
        let bits = width * 8;
        let mask = if bits == 64 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        assert_eq!(pointer_addend(mask, width).unwrap(), -1);
        assert_eq!(pointer_addend(19, width).unwrap(), 19);
        if bits < 64 {
            assert!(pointer_addend(mask + 1, width).is_err());
        }
    }
    assert!(pointer_addend(0, 0).is_err());
    assert!(pointer_addend(0, 9).is_err());
}
