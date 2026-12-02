//! 验证完整发射状态，不能仅凭失败后 bytes 为空断言事务正确。
use forge_ir::{Endianness, PReg, RegClass, RegRegion, RegStorage, RegTopology};
use forge_isa_runtime::emit::LabelRef;
use forge_isa_runtime::machine::cfi::{CfiDescription, CfiEntry, CfiEvent, CfiOp, CfiRegister};
use forge_isa_runtime::{CodeSink, RelocKind, SymbolRef};

fn description() -> CfiDescription {
    let reg = PReg::new(9, RegClass::GPR(16));
    let region = RegRegion::new(91, 0, 16);
    CfiDescription {
        topology: RegTopology::new([(reg, RegStorage::new(region, region))]).unwrap(),
        entry: CfiEntry {
            stack_register: 307,
            frame_register: None,
            return_register: 307,
            cfa_offset: 2,
            return_offset: None,
            return_bytes: 2,
        },
        registers: vec![CfiRegister {
            physical: reg,
            column: 307,
            bytes: 2,
        }],
    }
}

#[test]
fn failed_nested_emission_discards_labels_relocations_and_cfi() {
    let mut sink = CodeSink::new(Endianness::Big);
    sink.start_cfi(description()).unwrap();
    let bound = sink.new_label();
    sink.bind_label(bound);
    sink.put_bytes(&[0, 0]);
    sink.use_label_at(0, bound, RelocKind::relative(2, 0));
    let result: Result<(), &str> = sink.transaction(|staged| {
        assert_eq!(staged.offset(), 2);
        assert!(staged.bytes().is_empty());
        staged.bind_label(bound); // 重绑既有标签也不能污染父级。
        staged.put_bytes(&[0xff, 0xff]);
        let forgotten = staged.new_label();
        staged.use_label_at(2, forgotten, RelocKind::relative(2, 0));
        staged.add_reloc_ex(
            2,
            RelocKind::absolute(2),
            Some("probe"),
            SymbolRef::named("probe"),
            7,
        );
        staged.cfi_event(CfiEvent::RememberState).unwrap();
        staged.cfi_event(CfiEvent::AdjustSp(-10)).unwrap();
        assert!(staged.take_cfi().is_err());
        staged.transaction(|inner| {
            inner.put1(0xcc);
            inner.cfi_event(CfiEvent::AdjustSp(-20)).unwrap();
            Ok::<_, &str>(())
        })?;
        Err("late failure")
    });
    assert_eq!(result.unwrap_err(), "late failure");
    assert_eq!(sink.bytes(), [0, 0]);
    assert_eq!(sink.new_label(), LabelRef::Machine(1));
    sink.cfi_event(CfiEvent::AdjustSp(-4)).unwrap();
    assert_eq!(
        sink.take_cfi().unwrap().unwrap().rows,
        vec![(
            2,
            vec![CfiOp::DefCfa {
                register: 307,
                offset: 6
            }]
        )]
    );
    let (bytes, relocations) = sink.finish().unwrap();
    assert_eq!(bytes, [0, 0], "失败事务不得把原标签从 0 重绑为 2");
    assert!(relocations.is_empty());
}

#[test]
fn committed_emission_keeps_absolute_sites_and_cfi_state() {
    let mut sink = CodeSink::new(Endianness::Big);
    sink.start_cfi(description()).unwrap();
    sink.put_bytes(&[0xaa, 0xbb]);
    sink.cfi_event(CfiEvent::AdjustSp(-1)).unwrap();
    let previous = sink.new_label();
    sink.bind_label(previous);
    let next = sink
        .transaction(|staged| {
            // 同一 PC 的 CFI 行须与原末行合并，状态从原行继续计算。
            staged.cfi_event(CfiEvent::AdjustSp(-2)).unwrap();
            let next = staged.new_label();
            staged.put_bytes(&[0, 0]);
            staged.use_label_at(2, next, RelocKind::relative(2, 0));
            staged.transaction(|inner| {
                assert_eq!(inner.offset(), 4);
                inner.put_bytes(&[0, 0]);
                inner.use_label_at(4, previous, RelocKind::relative(2, 0));
                inner.cfi_event(CfiEvent::AdjustSp(-4)).unwrap();
                Ok::<_, forge_isa_runtime::IrError>(())
            })?;
            staged.bind_label(next);
            staged.add_reloc_ex(
                2,
                RelocKind::absolute(2),
                Some("external"),
                SymbolRef::named("target"),
                19,
            );
            Ok::<_, forge_isa_runtime::IrError>(next)
        })
        .unwrap();
    assert_eq!(next, LabelRef::Machine(1));
    assert_eq!(sink.new_label(), LabelRef::Machine(2));
    let cfi = sink.take_cfi().unwrap().unwrap();
    assert_eq!(
        cfi.rows,
        vec![
            (
                2,
                vec![
                    CfiOp::DefCfa {
                        register: 307,
                        offset: 3
                    },
                    CfiOp::DefCfa {
                        register: 307,
                        offset: 5
                    }
                ]
            ),
            (
                6,
                vec![CfiOp::DefCfa {
                    register: 307,
                    offset: 9
                }]
            ),
        ]
    );
    let (bytes, relocs) = sink.finish().unwrap();
    assert_eq!(bytes, [0xaa, 0xbb, 0, 4, 0xff, 0xfe]);
    assert_eq!(relocs.len(), 1);
    assert_eq!(
        (relocs[0].offset, relocs[0].addend, relocs[0].reloc.as_str()),
        (2, 19, "external")
    );
}

#[test]
fn aborted_entry_and_unwinding_leave_the_sink_reusable() {
    let mut sink = CodeSink::new(Endianness::Little);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _: Result<(), ()> = sink.transaction(|staged| {
            staged.start_cfi(description()).unwrap();
            staged.put1(0xcc);
            panic!("simulated encoder panic")
        });
    }));
    assert!(result.is_err());
    assert!(sink.bytes().is_empty());
    sink.transaction(|staged| {
        staged.start_cfi(description())?;
        staged.put1(0x90);
        staged.cfi_event(CfiEvent::AdjustSp(-2))
    })
    .unwrap();
    assert_eq!(sink.take_cfi().unwrap().unwrap().rows[0].0, 1);
    assert_eq!(sink.finish().unwrap().0, [0x90]);
}

#[test]
fn address_tokens_preserve_identity_across_nested_emission() {
    use forge_ir::{FuncRef, GlobalId};
    use forge_isa_runtime::LowerCtx;
    let symbols = [
        SymbolRef::Global(GlobalId::new(0)),
        SymbolRef::Function(FuncRef::new(0)),
        SymbolRef::named("same-name"),
        SymbolRef::Runtime("same-name".into()),
    ];
    let mut ctx = LowerCtx::new();
    assert!(ctx.address_token().is_err());
    let tokens: Vec<_> = symbols
        .iter()
        .map(|symbol| {
            ctx.current_address = Some(symbol.clone());
            ctx.address_token().unwrap()
        })
        .collect();
    assert_eq!(tokens, [-1, -2, -3, -4]);
    assert!(ctx.function_token().is_err(), "缺少被调函数必须拒绝");
    ctx.current_func_ref = Some(FuncRef::new(0));
    assert_eq!(
        ctx.function_token().unwrap(),
        -2,
        "函数编号0不等于符号表第一项"
    );
    ctx.current_func_ref = None;
    assert!(ctx.function_token().is_err(), "不沿用上一条调用的函数");
    for (symbol, &token) in symbols.iter().zip(&tokens) {
        ctx.current_address = Some(symbol.clone());
        assert_eq!(ctx.address_token().unwrap(), token);
    }
    ctx.current_address = None;
    assert!(ctx.address_token().is_err(), "不沿用上一条指令的符号");
    // 辅助符号注册不依赖当前取址，也不能覆盖它；相同拼写仍按身份分别去重。
    let resolver = SymbolRef::Runtime("resolver".into());
    assert_eq!(ctx.symbol_token(resolver.clone()).unwrap(), -5);
    assert!(ctx.current_address.is_none());
    ctx.current_address = Some(symbols[0].clone());
    assert_eq!(ctx.symbol_token(resolver).unwrap(), -5);
    assert_eq!(ctx.address_token().unwrap(), -1);
    let mut sink = CodeSink::new(Endianness::Big);
    assert!(sink.address_symbol(-1).is_err());
    sink.set_address_symbols(ctx.address_symbols().to_vec().into())
        .unwrap();
    sink.put1(0xaa);
    sink.transaction(|staged| {
        assert!(
            staged
                .set_address_symbols(vec![SymbolRef::named("wrong")].into())
                .is_err()
        );
        staged.transaction(|inner| {
            for (symbol, &token) in symbols.iter().zip(&tokens) {
                assert_eq!(inner.address_symbol(token)?, *symbol);
                let site = inner.offset();
                inner.put_bytes(&[0; 2]);
                inner.add_reloc_ex(
                    site,
                    RelocKind::absolute(2),
                    Some("address"),
                    inner.address_symbol(token)?,
                    0,
                );
            }
            Ok::<_, forge_isa_runtime::IrError>(())
        })
    })
    .unwrap();
    for invalid in [0, 1, -6, i64::MIN] {
        assert!(sink.address_symbol(invalid).is_err());
    }
    let before = sink.bytes().to_vec();
    assert!(sink.set_address_symbols(std::sync::Arc::from([])).is_err());
    let result = sink.transaction(|staged| {
        staged.put1(0xcc);
        staged.address_symbol(-6)
    });
    assert!(result.is_err());
    assert_eq!(sink.bytes(), before);
    let (bytes, relocations) = sink.finish().unwrap();
    assert_eq!(bytes, [0xaa, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        relocations
            .iter()
            .map(|r| r.symbol.clone())
            .collect::<Vec<_>>(),
        symbols
    );
    assert_eq!(
        relocations.iter().map(|r| r.offset).collect::<Vec<_>>(),
        [1, 3, 5, 7]
    );
}
