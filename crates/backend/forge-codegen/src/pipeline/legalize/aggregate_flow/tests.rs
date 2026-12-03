use super::*;
use std::collections::HashMap;
mod evaluate;

fn fixture(pointer_bits: u32, endian: Endianness, size: u64, switch: bool) -> Function {
    let types = TypeContext::new();
    let object = types.array_ty(TypeId::I8, size);
    let mut b = FunctionBuilder::new(
        "flow_bytes",
        types,
        FunctionSignature::new(
            &[
                (TypeId::PTR, "left"),
                (TypeId::PTR, "right"),
                (TypeId::PTR, "out"),
                (TypeId::I8, "count"),
                (TypeId::I8, "choice"),
            ],
            &[],
        ),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout
        .pointer_layout
        .insert(0, (pointer_bits / 8, pointer_bits / 8));
    b.set_data_layout(layout);
    let (entry, p) = b.create_entry_block();
    let (repeat, r) =
        b.create_block_with_params(&[(object, "a"), (object, "b"), (TypeId::I8, "n")]);
    let (done, d) = b.create_block_with_params(&[(object, "a"), (object, "b")]);
    b.switch_to_block(entry);
    let left = b.load(p[0], object);
    let right = b.load(p[1], object);
    if size != 0 {
        let changed = b.const_int(0xee, TypeId::I8);
        b.store(changed, p[0]);
    }
    let zero = b.const_int(0, TypeId::I8);
    let reverse = b.icmp(IntCC::Ne, p[4], zero);
    b.branch(
        reverse,
        repeat,
        &[right, left, p[3]],
        repeat,
        &[left, right, p[3]],
    );
    b.switch_to_block(repeat);
    let again = b.icmp(IntCC::Ne, r[2], zero);
    let one = b.const_int(1, TypeId::I8);
    let next = b.isub(r[2], one);
    b.branch(again, repeat, &[r[1], r[0], next], done, &[r[0], r[1]]);
    b.switch_to_block(done);
    let two = b.const_int(2, TypeId::I8);
    let choose_second = b.icmp(IntCC::Eq, p[4], two);
    let selected = b.select(choose_second, d[1], d[0]);
    b.store(selected, p[2]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    if switch {
        f.switch(
            entry,
            p[4],
            repeat,
            [left, right, p[3]],
            &[
                (1, repeat, &[right, left, p[3]]),
                (2, repeat, &[right, left, p[3]]),
            ],
        );
    }
    f
}

fn lower(f: &mut Function, word_bits: u16) {
    super::super::aggregate_snapshot::capture_loads(f).unwrap();
    let mut places = Places::default();
    let flow = Flow::prepare(f, &[word_bits], &mut places).unwrap();
    flow.finish(f, &mut places).unwrap();
    super::super::agg_param::expand_large_aggs(f, &mut places).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
}

#[test]
fn aggregate_edges_preserve_bytes_and_parallel_loop_values_on_target_layouts() {
    for pointer in [8, 16, 32, 64] {
        for word in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for size in [0, 1, 3, 7, 9, 17] {
                    for switch in [false, true] {
                        let original = fixture(pointer, endian, size, switch);
                        let mut lowered = original.clone();
                        lower(&mut lowered, word);
                        for count in [0, 1, 2, 5] {
                            for choice in 0..3 {
                                let args = [1, 24, 224, count, choice];
                                let initial: HashMap<_, _> = (0..size)
                                    .flat_map(|i| {
                                        [
                                            (1 + i, (i * 13 + 7) as u8),
                                            (24 + i, (i * 17 + 131) as u8),
                                            (224 + i, 0),
                                        ]
                                    })
                                    .collect();
                                let mut expected = initial.clone();
                                let mut actual = initial;
                                evaluate::execute(&original, &args, &mut expected);
                                evaluate::execute(&lowered, &args, &mut actual);
                                for i in 0..size {
                                    for base in [1, 24, 224] {
                                        assert_eq!(
                                            actual[&(base + i)],
                                            expected[&(base + i)],
                                            "ptr={pointer}, word={word}, endian={endian:?}, size={size}, switch={switch}, n={count}, choice={choice}, byte={i}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn select_captures_parameter_object_before_storage_changes() {
    for endian in [Endianness::Little, Endianness::Big] {
        let types = TypeContext::new();
        let object = types.array_ty(TypeId::I8, 7);
        let mut b = FunctionBuilder::new(
            "select_snapshot",
            types,
            FunctionSignature::new(
                &[
                    (TypeId::PTR, "src"),
                    (TypeId::PTR, "out"),
                    (TypeId::I8, "choice"),
                ],
                &[],
            ),
        );
        b.set_data_layout(DataLayout {
            endianness: endian,
            ..Default::default()
        });
        let (entry, p) = b.create_entry_block();
        let zero = b.const_int(0, TypeId::I8);
        let cond = b.icmp(IntCC::Ne, p[2], zero);
        let left = b.undef(object);
        let right = b.undef(object);
        let selected = b.select(cond, left, right);
        let overwrite = b.const_int(0xee, TypeId::I8);
        b.store(overwrite, p[0]);
        b.store(selected, p[1]);
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        // 模拟 ABI 按引用对象的共享位置；Select 必须在外部写发生前捕获对象。
        let mut places = Places::default();
        for value in [left, right] {
            let ValueDef::Inst(id, _) = *f.dfg.value_def(value).unwrap() else {
                unreachable!()
            };
            f.tombstone_inst(id);
            places.set(value, Place::Mem(p[0]));
        }
        Flow::prepare(&mut f, &[16], &mut places)
            .unwrap()
            .finish(&mut f, &mut places)
            .unwrap();
        super::super::agg_param::expand_large_aggs(&mut f, &mut places).unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        for choice in [0, 1] {
            let mut memory: HashMap<_, _> = (0..7)
                .flat_map(|i| [(1 + i, (i * 13 + 7) as u8), (224 + i, 0)])
                .collect();
            evaluate::execute(&f, &[1, 224, choice], &mut memory);
            assert_eq!(memory[&1], 0xee);
            for i in 0..7 {
                assert_eq!(memory[&(224 + i)], (i * 13 + 7) as u8);
            }
        }
        assert_eq!(f.entry(), entry);
    }
}
