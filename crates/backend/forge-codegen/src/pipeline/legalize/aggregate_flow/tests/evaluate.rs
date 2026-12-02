//! 独立按 IR 值语义执行，聚合值直接持有字节；栈槽按静态 Inst 身份跨循环复用。
use forge_ir::*;
use std::collections::HashMap;

#[derive(Clone, Debug)]
enum Data {
    Integer(u64),
    Object(Vec<u8>),
}
impl Data {
    fn integer(&self) -> u64 {
        match self {
            Self::Integer(value) => *value,
            _ => panic!("integer required"),
        }
    }
}

pub(super) fn execute(f: &Function, arguments: &[u64], memory: &mut HashMap<u64, u8>) {
    let mut values: HashMap<Value, Data> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip(arguments.iter().copied().map(Data::Integer))
        .collect();
    let mut slots = HashMap::new();
    let mut next_slot = 48;
    let mut block = f.entry();
    let types = f.types.borrow();
    for _ in 0..64 {
        for &id in &f.dfg.block(block).inst_order {
            let inst = f.dfg.inst_data(id);
            if inst.is_tombstone() {
                continue;
            }
            let args: Vec<_> = inst.operands.iter().map(|v| values[v].clone()).collect();
            let result_ty = inst.results.first().and_then(|v| f.dfg.value_type(*v));
            let result = match inst.opcode {
                Opcode::Alloca => {
                    let slot = *slots.entry(id).or_insert_with(|| {
                        let Immediate::Uint(size) = inst.immediates[1] else {
                            panic!("alloca count")
                        };
                        let slot = next_slot;
                        next_slot += size + 1;
                        assert!(next_slot < 224, "夹具槽不能覆盖外部对象");
                        for i in 0..size {
                            assert!(memory.insert(slot + i, 0xcc).is_none());
                        }
                        slot
                    });
                    Data::Integer(slot)
                }
                Opcode::Iconst => Data::Integer(
                    f.constants
                        .as_i64(inst.immediates[0].as_const().unwrap())
                        .unwrap() as u64,
                ),
                Opcode::Iadd => Data::Integer(args[0].integer().wrapping_add(args[1].integer())),
                Opcode::Isub => Data::Integer(args[0].integer().wrapping_sub(args[1].integer())),
                Opcode::Ishl => Data::Integer(args[0].integer() << args[1].integer()),
                Opcode::Ushr => Data::Integer(args[0].integer() >> args[1].integer()),
                Opcode::Bor => Data::Integer(args[0].integer() | args[1].integer()),
                Opcode::Copy | Opcode::Uextend | Opcode::Ireduce => args[0].clone(),
                Opcode::Icmp => {
                    let yes = match inst.immediates[0] {
                        Immediate::IntCC(IntCC::Eq) => args[0].integer() == args[1].integer(),
                        Immediate::IntCC(IntCC::Ne) => args[0].integer() != args[1].integer(),
                        cc => panic!("unexpected condition {cc:?}"),
                    };
                    Data::Integer(u64::from(yes))
                }
                Opcode::Select => args[if args[0].integer() != 0 { 1 } else { 2 }].clone(),
                Opcode::Load => {
                    let ty = result_ty.unwrap();
                    let size = types.size_bytes(ty) as usize;
                    let bytes: Vec<_> = (0..size)
                        .map(|i| {
                            *memory
                                .get(&(args[0].integer() + i as u64))
                                .expect("越界读取")
                        })
                        .collect();
                    if types.is_aggregate(ty) {
                        Data::Object(bytes)
                    } else {
                        let mut value = 0;
                        for (i, byte) in bytes.into_iter().enumerate() {
                            let index = if types.data_layout.endianness == Endianness::Little {
                                i
                            } else {
                                size - i - 1
                            };
                            value |= u64::from(byte) << (index * 8);
                        }
                        Data::Integer(value)
                    }
                }
                Opcode::Store => {
                    let size =
                        types.size_bytes(f.dfg.value_type(inst.operands[0]).unwrap()) as usize;
                    let bytes = match &args[0] {
                        Data::Object(bytes) => bytes.clone(),
                        Data::Integer(value) => (0..size)
                            .map(|i| {
                                let index = if types.data_layout.endianness == Endianness::Little {
                                    i
                                } else {
                                    size - i - 1
                                };
                                (value >> (index * 8)) as u8
                            })
                            .collect(),
                    };
                    for (i, byte) in bytes.into_iter().enumerate() {
                        *memory
                            .get_mut(&(args[1].integer() + i as u64))
                            .expect("越界写入") = byte;
                    }
                    continue;
                }
                op => panic!("unexpected opcode {op:?}"),
            };
            let result = match result {
                Data::Integer(value) => {
                    let bits = types.scalar_bits(result_ty.unwrap()).unwrap();
                    Data::Integer(value & (u64::MAX >> (64 - bits)))
                }
                value => value,
            };
            values.insert(inst.results[0], result);
        }
        let (target, args) = match f.dfg.term_kind(block).unwrap() {
            TermKind::Return => return,
            TermKind::Jump => f.dfg.term_jump(block).unwrap(),
            TermKind::Branch => {
                let (cond, yes, ya, no, na) = f.dfg.term_branch(block).unwrap();
                if values[&cond].integer() != 0 {
                    (yes, ya)
                } else {
                    (no, na)
                }
            }
            TermKind::Switch => {
                let view = f.dfg.term_switch(block).unwrap();
                let discriminant = values[&view.discriminant].integer() as i64;
                view.cases
                    .iter()
                    .find(|c| c.value == discriminant)
                    .map(|c| (c.target, c.args))
                    .unwrap_or((view.default_block, view.default_args))
            }
            kind => panic!("unexpected terminator {kind:?}"),
        };
        // 先取得整条边的值，再更新参数，模拟 SSA 并行赋值；绝不能逐个交换。
        let incoming: Vec<_> = args.iter().map(|v| values[v].clone()).collect();
        assert_eq!(incoming.len(), f.dfg.block_param_values(target).len());
        values.extend(
            f.dfg
                .block_param_values(target)
                .iter()
                .copied()
                .zip(incoming),
        );
        block = target;
    }
    panic!("unexpected nontermination");
}
