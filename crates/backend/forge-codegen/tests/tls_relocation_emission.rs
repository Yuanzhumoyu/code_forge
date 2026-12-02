//! 外部窄指针、大端宽指令的真实生成物；字段发射与系统 TLS 取址分开验收。
use forge_codegen::{AllocResult, CodeSink, RelocKind, SymbolRef, TargetMachine};
use forge_ir::{Endianness, TlsRelocationKind as T};
include!("isa/declarations/tls_relocation_emission.rs");

#[test]
fn external_tls_emission_keeps_symbol_semantics_width_and_instruction_base() {
    let machine = tls100::TargetMachine::new();
    for (inst, semantic, name, relative, opcode) in [
        (
            tls100::Inst::Thread { offset: -1 },
            T::ThreadOffset,
            "thread",
            false,
            1,
        ),
        (
            tls100::Inst::Module { offset: -1 },
            T::ModuleOffset,
            "module",
            false,
            2,
        ),
        (
            tls100::Inst::GotThread { offset: -1 },
            T::GotThreadOffset,
            "got_thread",
            true,
            3,
        ),
        (
            tls100::Inst::Dynamic { offset: -1 },
            T::GotDynamicIndex,
            "dynamic",
            true,
            4,
        ),
        (
            tls100::Inst::GotModule { offset: -1 },
            T::GotModuleIndex,
            "got_module",
            false,
            5,
        ),
        (
            tls100::Inst::Descriptor { offset: -1 },
            T::GotDescriptor,
            "descriptor",
            true,
            6,
        ),
    ] {
        let mut sink = CodeSink::new(Endianness::Big);
        sink.set_address_symbols(vec![SymbolRef::named("state")].into())
            .unwrap();
        machine
            .encoder()
            .encode(&inst, &AllocResult::new(), &mut sink)
            .unwrap();
        let (code, relocations) = sink.finish().unwrap();
        let mut expected = [0; 13];
        expected[1] = opcode << 4;
        assert_eq!(code, expected);
        assert_eq!(relocations.len(), 1);
        let relocation = &relocations[0];
        let kind = RelocKind::Tls {
            width: 13,
            kind: semantic,
            relative,
            adjustment: 0,
        };
        assert_eq!(relocation.kind, kind);
        assert_eq!(relocation.endian, Endianness::Big);
        assert_eq!(relocation.offset, 0);
        assert_eq!(relocation.symbol, SymbolRef::named("state"));
        assert_eq!(relocation.reloc.as_str(), name);
        assert_eq!(relocation.addend, 257);
        // 只编码独立给定的 TLS 数学偏移，不用普通绝对地址解出线程位置。
        let patcher = machine.reloc_patcher().unwrap();
        let mut patched = code.clone();
        patcher
            .encode(&mut patched, kind, name, -19, Endianness::Big)
            .unwrap();
        expected[3..5].copy_from_slice(&(-19i16).to_be_bytes());
        assert_eq!(patched, expected);
        let wrong = RelocKind::relative(13, 0);
        let before = patched.clone();
        assert!(
            patcher
                .encode(&mut patched, wrong, name, 0, Endianness::Big)
                .is_err()
        );
        assert_eq!(patched, before);
    }
}

#[test]
fn symbol_marker_preserves_register_bits_and_requires_link_metadata() {
    let machine = tls100::TargetMachine::new();
    let mut sink = CodeSink::new(Endianness::Big);
    sink.set_address_symbols(vec![SymbolRef::named("state")].into())
        .unwrap();
    sink.put_bytes(&[0xa5, 0x5a]);
    let inst = tls100::Inst::DescriptorCall {
        symbol: -1,
        src: tls100::Reg::r1,
    };
    machine
        .encoder()
        .encode(&inst, &AllocResult::new(), &mut sink)
        .unwrap();
    let (code, relocations) = sink.finish().unwrap();
    let mut expected = [0; 13];
    expected[1] = 0x70;
    expected[4] = 1;
    assert_eq!(&code[2..], expected);
    let relocation = &relocations[0];
    assert_eq!(relocations.len(), 1);
    assert_eq!(relocation.offset, 2);
    assert_eq!(relocation.kind.tls_kind(), Some(T::DescriptorCall));
    assert_eq!(relocation.kind.width_bytes(), 13);
    assert_eq!(relocation.symbol, SymbolRef::named("state"));
    assert_eq!(relocation.addend, 257);
    // 链接标记没有数值落点，哪怕解析值非零也不能覆盖调用寄存器。
    let patcher = machine.reloc_patcher().unwrap();
    let mut patched = expected;
    patcher
        .encode(
            &mut patched,
            relocation.kind,
            "descriptor_call",
            0x7fff,
            Endianness::Big,
        )
        .unwrap();
    assert_eq!(patched, expected);
    assert!(
        patcher
            .encode(
                &mut patched,
                RelocKind::absolute(13),
                "descriptor_call",
                0,
                Endianness::Big
            )
            .is_err()
    );
    assert_eq!(patched, expected);
    let (decoded, used) = tls100::decode(&expected).unwrap();
    assert_eq!(used, 13);
    assert_eq!(
        decoded,
        tls100::Inst::DescriptorCall {
            symbol: 0,
            src: tls100::Reg::r1
        }
    );
    for symbol in [0, 42, -2] {
        let mut sink = CodeSink::new(Endianness::Big);
        sink.set_address_symbols(vec![SymbolRef::named("state")].into())
            .unwrap();
        sink.put_bytes(&[0xa5]);
        let invalid = tls100::Inst::DescriptorCall {
            symbol,
            src: tls100::Reg::r1,
        };
        assert!(
            machine
                .encoder()
                .encode(&invalid, &AllocResult::new(), &mut sink)
                .is_err()
        );
        let (bytes, records) = sink.finish().unwrap();
        assert_eq!(bytes, [0xa5]);
        assert!(records.is_empty());
    }
}
