//! 独立地址边界核对：槽身份、页基准和协议字段不能因具体ISA或宿主位宽改变。
use forge_isa_runtime::{AddressBase, RelocKind, RelocationTarget};

#[test]
fn page_difference_aligns_each_address_before_subtraction() {
    for target in [RelocationTarget::Direct, RelocationTarget::Got] {
        for (bits, adjustment, symbol, addend, site, expected) in [
            (4, 0, 0x210, 0, 0x10f, 0x110),
            (12, 0, 0x2008, 0, 0x1ffc, 0x1000),
            (12, 0, 0x1ffc, 0, 0x2008, -0x1000),
            (12, 0, 0x1ff8, 8, 0x1000, 0x1000),
            (12, -4, 0x2008, 0, 0xffc, 0x1000),
        ] {
            let kind = RelocKind::address(
                3,
                target,
                AddressBase::Relative {
                    adjustment,
                    page_bits: bits,
                },
            );
            // 手写跨页结果同时覆盖借位与PC修正；对S-P再取页会在这些例子产生不同答案。
            assert_eq!(kind.resolve(symbol, addend, site).unwrap(), expected);
        }
    }
}

#[test]
fn address_wire_parts_preserve_identity_base_and_page_granularity() {
    for width in [1, 2, 3, 4, 8, 24] {
        for (target, tag) in [
            (RelocationTarget::Direct, 1),
            (RelocationTarget::Got, 0x102),
        ] {
            for page_bits in [0, 4, 12, 32, 63] {
                let kind = RelocKind::address(
                    width,
                    target,
                    AddressBase::Relative {
                        adjustment: -3,
                        page_bits,
                    },
                );
                let wire = (tag | u32::from(page_bits) << 16, width, -3);
                assert_eq!(kind.wire_parts(), wire);
                assert_eq!(
                    RelocKind::from_wire_parts(wire.0, wire.1, wire.2).unwrap(),
                    kind
                );
            }
        }
        let got = RelocKind::address(width, RelocationTarget::Got, AddressBase::Absolute);
        assert_eq!(got.wire_parts(), (2, width, 0));
        assert!(got.needs_got() && !got.is_relative() && !got.is_absolute());
        assert_eq!(got.resolve(0xffff, 1, 73).unwrap(), 0x10000);
    }
    for (tag, width, adjustment) in [
        (0x100, 4, 0),
        (0x101, 4, 0),
        (0x402, 4, 0),
        (0x400102, 4, 0),
        (0x10002, 4, 0),
        (0x1000102, 4, 0),
        (2, 4, 1),
        (1, 0, 0),
    ] {
        assert!(
            RelocKind::from_wire_parts(tag, width, adjustment).is_err(),
            "{tag:x}"
        );
    }
}
