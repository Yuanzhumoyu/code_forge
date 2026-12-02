//! JIT 与其他消费者共用运行时重定位计算及原子字段写入。
pub(super) use forge_isa_runtime::relocation::apply;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SymbolRef;
    use crate::{RelocKind, Relocation};
    use forge_ir::Endianness;

    #[test]
    fn fields_obey_width_endian_addend_and_never_partially_write_on_error() {
        for width in [1u32, 2, 3, 4, 8, 16, 32] {
            for endian in [Endianness::Little, Endianness::Big] {
                for kind in [RelocKind::absolute(width), RelocKind::relative(width, -1)] {
                    let reloc = Relocation {
                        endian,
                        offset: 1,
                        kind,
                        symbol: SymbolRef::named("target"),
                        reloc: Default::default(),
                        addend: 3,
                    };
                    let mut code = vec![0x5a; width as usize + 2];
                    apply(&mut code, &reloc, 7, 9, None).unwrap();
                    // Absolute = 7+3，Relative = 7+3-(9+1)-1；独立期待值。
                    let mut expected = if kind.is_absolute() {
                        vec![0; width as usize]
                    } else {
                        vec![0xff; width as usize]
                    };
                    if kind.is_absolute() {
                        expected[0] = 10;
                    }
                    if endian == Endianness::Big {
                        expected.reverse();
                    }
                    assert_eq!(&code[1..1 + width as usize], expected);
                    assert_eq!(code[0], 0x5a);
                    assert_eq!(*code.last().unwrap(), 0x5a);
                }
            }
        }
        for (kind, target, offset) in [
            (RelocKind::absolute(1), 256, 0),
            (RelocKind::relative(1, 0), 128, 0),
            (RelocKind::absolute(0), 0, 0),
            (RelocKind::absolute(4), 0, usize::MAX),
            (RelocKind::absolute(8), 0, 1),
        ] {
            let reloc = Relocation {
                endian: Endianness::Little,
                offset,
                kind,
                symbol: SymbolRef::named("bad"),
                reloc: Default::default(),
                addend: 0,
            };
            let mut code = [0x5a; 8];
            assert!(apply(&mut code, &reloc, target, 0, None).is_err());
            assert_eq!(code, [0x5a; 8]);
        }
    }
}
