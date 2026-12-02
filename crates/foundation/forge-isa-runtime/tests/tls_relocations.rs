//! 独立核对 TLS 位置、寻址基准和普通链接拒绝；字段宽度不代表实际机器支持。
use forge_ir::{Endianness, TlsRelocationKind as T};
use forge_isa_runtime::machine::reloc_patcher::RelocPatcher;
use forge_isa_runtime::{IrError, RelocKind, Relocation, SymbolRef, relocation};

const CASES: [(T, u32, bool); 7] = [
    (T::ThreadOffset, 3, false),
    (T::ModuleOffset, 4, false),
    (T::GotThreadOffset, 5, true),
    (T::GotDynamicIndex, 6, true),
    (T::GotModuleIndex, 7, true),
    (T::GotDescriptor, 8, true),
    (T::DescriptorCall, 9, false),
];

#[test]
fn tls_wire_identity_keeps_address_base_separate_from_slot_contents() {
    for (semantic, tag, allows_pc) in CASES {
        for width in [1, 2, 3, 4, 8, 24] {
            for relative in [false, true] {
                let adjustment = if relative { -3 } else { 0 };
                let wire_tag = tag | if relative { 0x100 } else { 0 };
                let decoded = RelocKind::from_wire_parts(wire_tag, width, adjustment);
                if relative && !allows_pc {
                    assert!(decoded.is_err());
                    continue;
                }
                let kind = decoded.unwrap();
                assert_eq!(
                    kind,
                    RelocKind::Tls {
                        width,
                        kind: semantic,
                        relative,
                        adjustment
                    }
                );
                assert_eq!(kind.wire_parts(), (wire_tag, width, adjustment));
                assert_eq!(kind.is_relative(), relative);
                assert!(
                    !kind.needs_got(),
                    "普通 GOT 链接器不得为 TLS 创建绝对地址槽"
                );
            }
        }
    }
    for (tag, width, adjustment) in [
        (0, 4, 1),
        (3, 0, 0),
        (5, 4, -4),
        (0x103, 4, 0),
        (0x109, 4, 0),
        (10, 4, 0),
        (0x200, 4, 0),
        (u32::MAX, 4, 0),
    ] {
        assert!(RelocKind::from_wire_parts(tag, width, adjustment).is_err());
    }
}

struct MustNotEncode;
impl RelocPatcher for MustNotEncode {
    fn encode(
        &self,
        _: &mut [u8],
        _: RelocKind,
        _: &str,
        _: i128,
        _: Endianness,
    ) -> Result<(), IrError> {
        panic!("普通地址解析不能进入 TLS 字段编码器")
    }
}

#[test]
fn ordinary_address_linking_rejects_every_tls_kind_without_mutation() {
    for (semantic, _, allows_pc) in CASES {
        for endian in [Endianness::Little, Endianness::Big] {
            let kind = RelocKind::Tls {
                width: 3,
                kind: semantic,
                relative: allows_pc,
                adjustment: if allows_pc { -3 } else { 0 },
            };
            assert!(kind.resolve(u64::MAX, i64::MIN, 0).is_err());
            let record = Relocation {
                offset: 1,
                kind,
                endian,
                reloc: "tls_position".into(),
                symbol: SymbolRef::named("state"),
                addend: 17,
            };
            for patcher in [None, Some(&MustNotEncode as &dyn RelocPatcher)] {
                let mut code = [0xa5; 5];
                let error = relocation::apply(&mut code, &record, 73, 101, patcher).unwrap_err();
                assert!(error.to_string().contains("[cap:TLS]"), "{error}");
                assert_eq!(code, [0xa5; 5]);
            }
        }
    }
}
