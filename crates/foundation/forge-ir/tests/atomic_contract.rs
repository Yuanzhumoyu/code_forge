//! 原子语义必须穿过解析、打印、二进制和验证；宿主宽度不决定访问宽度。
use forge_ir::*;
use forge_ir_llvm::parse_module;

#[test]
fn atomic_text_and_binary_preserve_order_scope_alignment_and_volatility() {
    for pointer_bits in [8, 16, 32, 64] {
        for endian in ["e", "E"] {
            for bits in [8, 16, 32, 64, 128] {
                for (load, store) in [
                    ("unordered", "unordered"),
                    ("monotonic", "monotonic"),
                    ("acquire", "release"),
                    ("seq_cst", "seq_cst"),
                ] {
                    let size = bits / 8;
                    let source = format!(
                        r#"target datalayout = "{endian}-p:{pointer_bits}:{pointer_bits}"
define i{bits} @atom(ptr %p, i{bits} %v) {{
entry:
  %old = load atomic volatile i{bits}, ptr %p syncscope("singlethread") {load}, align {size}
  store atomic volatile i{bits} %v, ptr %p {store}, align {size}
  %rmw = atomicrmw volatile add ptr %p, i{bits} %v syncscope("singlethread") acq_rel, align {size}
  %cas = cmpxchg weak volatile ptr %p, i{bits} %old, i{bits} %v syncscope("singlethread") seq_cst acquire, align {size}
  fence syncscope("singlethread") acquire
  ret i{bits} %old
}}
"#
                    );
                    let module = parse_module(&source).unwrap();
                    let f = module.get_function(FuncRef::new(0));
                    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
                    let atoms: Vec<_> = f
                        .dfg
                        .insts()
                        .filter_map(|(_, i)| {
                            i.atomic_info().unwrap().map(|a| (i.opcode, a, i.mem_flags))
                        })
                        .collect();
                    assert_eq!(atoms.len(), 5);
                    assert_eq!(atoms[0].0, Opcode::AtomicLoad);
                    assert_eq!(atoms[1].0, Opcode::AtomicStore);
                    assert_eq!(atoms[0].1.scope, SynchronizationScope::SingleThread);
                    assert_eq!(atoms[1].1.scope, SynchronizationScope::CrossThread);
                    assert!(atoms[3].1.weak);
                    assert_eq!(atoms[0].1.align, Some(size));
                    assert!(atoms[..4].iter().all(|a| a.2.is_volatile()));
                    let binary = module.to_binary();
                    let decoded = Module::from_binary(&binary).unwrap();
                    let text =
                        forge_ir::text::TextExt::to_text(&decoded, &forge_ir_llvm_text::LlvmPrint)
                            .expect("print");
                    assert!(text.contains("load atomic volatile"));
                    assert!(text.contains("store atomic volatile"));
                    let reparsed = parse_module(&text).unwrap();
                    let f = reparsed.get_function(FuncRef::new(0));
                    let after: Vec<_> = f
                        .dfg
                        .insts()
                        .filter_map(|(_, i)| {
                            i.atomic_info().unwrap().map(|a| (i.opcode, a, i.mem_flags))
                        })
                        .collect();
                    assert_eq!(after, atoms);
                    assert_eq!(
                        forge_ir::text::TextExt::to_text(&reparsed, &forge_ir_llvm_text::LlvmPrint)
                            .expect("print"),
                        text
                    );
                }
            }
        }
    }
}

fn access_function(ty: TypeId, order: Ordering, align: u32, store: bool) -> Function {
    let mut b = FunctionBuilder::new(
        "access",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "v")], &[]),
    );
    let (entry, p) = b.create_entry_block();
    b.switch_to_block(entry);
    if store {
        b.atomic_store(p[1], p[0], AtomicAccess::new(order, align));
    } else {
        b.atomic_load(p[0], ty, AtomicAccess::new(order, align));
    }
    b.ret(&[]);
    b.finish().unwrap()
}

#[test]
fn invalid_atomic_contracts_are_rejected() {
    for (ty, order, align, store) in [
        (TypeId::I32, Ordering::Release, 4, false),
        (TypeId::I32, Ordering::AcquireRelease, 4, false),
        (TypeId::I32, Ordering::Acquire, 4, true),
        (TypeId::I32, Ordering::NotAtomic, 4, true),
        (TypeId::I32, Ordering::Monotonic, 0, false),
        (TypeId::I32, Ordering::Monotonic, 2, false),
        (TypeId::I32, Ordering::Monotonic, 3, false),
        (TypeId::BOOL, Ordering::Monotonic, 1, false),
    ] {
        let f = access_function(ty, order, align, store);
        assert!(
            Verifier::with_ctx(f.types.clone()).verify(&f).is_err(),
            "{ty:?} {order:?} align={align} store={store}"
        );
    }
    for slot in 0..3 {
        let mut f = access_function(TypeId::I32, Ordering::Acquire, 4, false);
        let i = f
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::AtomicLoad)
            .unwrap()
            .0;
        f.dfg.inst_mut(i).immediates[slot] = Immediate::Uint(u64::MAX);
        assert!(Verifier::with_ctx(f.types.clone()).verify(&f).is_err());
    }
    let unknown = "define i32 @f(ptr %p) { entry: %x = load atomic i32, ptr %p syncscope(\"agent\") acquire, align 4 ret i32 %x }";
    assert!(parse_module(unknown).is_err());
    let unsupported = "define void @f(ptr %p) { entry: %x = atomicrmw uinc_wrap ptr %p, i32 4 monotonic ret void }";
    assert!(
        parse_module(unsupported).is_err(),
        "unsupported RMW must not silently become xchg"
    );
    assert!(parse_module(include_str!("llvm_assembler_cases/atomic.ll")).is_err());
    let elementwise = "define void @f(ptr %p) { entry: %x = load atomic elementwise <2 x float>, ptr %p monotonic, align 4 ret void }";
    assert!(
        parse_module(elementwise).is_err(),
        "elementwise atomic cannot become one scalar access"
    );
}

#[test]
fn binary_rejects_unknown_atomic_encoding_and_previous_version() {
    let module = parse_module(
        "define i32 @f(ptr %p) { entry: %v = load atomic i32, ptr %p acquire, align 4 ret i32 %v }",
    )
    .unwrap();
    let mut bytes = module.to_binary();
    bytes[8] = (IR_FORMAT_VERSION - 1) as u8;
    assert!(Module::from_binary(&bytes).is_err());
    for slot in 0..3 {
        let mut bad = Module::from_binary(&module.to_binary()).unwrap();
        let f = bad.get_function_mut(FuncRef::new(0));
        let i = f
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::AtomicLoad)
            .unwrap()
            .0;
        f.dfg.inst_mut(i).immediates[slot] = Immediate::Uint(u64::MAX);
        assert!(Module::from_binary(&bad.to_binary()).is_err());
    }
}

#[test]
fn cmpxchg_orderings_and_fences_are_validated_independently() {
    for success in [
        Ordering::Monotonic,
        Ordering::Acquire,
        Ordering::Release,
        Ordering::AcquireRelease,
        Ordering::SequentiallyConsistent,
    ] {
        for failure in [
            Ordering::NotAtomic,
            Ordering::Unordered,
            Ordering::Monotonic,
            Ordering::Acquire,
            Ordering::Release,
            Ordering::AcquireRelease,
            Ordering::SequentiallyConsistent,
        ] {
            let mut b = FunctionBuilder::new(
                "cas",
                TypeContext::new(),
                FunctionSignature::new(&[(TypeId::PTR, "p"), (TypeId::I32, "v")], &[]),
            );
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            b.cmpxchg(p[0], p[1], p[1], success, failure, true);
            b.ret(&[]);
            let f = b.finish().unwrap();
            let valid = matches!(
                failure,
                Ordering::Monotonic | Ordering::Acquire | Ordering::SequentiallyConsistent
            );
            assert_eq!(
                Verifier::with_ctx(f.types.clone()).verify(&f).is_ok(),
                valid
            );
        }
    }
    for order in [
        Ordering::NotAtomic,
        Ordering::Unordered,
        Ordering::Monotonic,
        Ordering::Acquire,
        Ordering::Release,
        Ordering::AcquireRelease,
        Ordering::SequentiallyConsistent,
    ] {
        let mut b = FunctionBuilder::new(
            "fence",
            TypeContext::new(),
            FunctionSignature::new(&[], &[]),
        );
        b.create_block_here();
        b.fence(order);
        b.ret(&[]);
        let f = b.finish().unwrap();
        assert_eq!(
            Verifier::with_ctx(f.types.clone()).verify(&f).is_ok(),
            order.is_acquire() || order.is_release()
        );
    }
}
