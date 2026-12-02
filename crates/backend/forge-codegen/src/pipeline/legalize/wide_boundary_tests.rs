//! 执行生产 ABI 物化和拆肢后的 IR，以独立字节模型验证四个传递方向。
//! 合成目标只能证明通用逻辑，不代表原生窄 ISA 的发射与执行支持。
use super::*;
use forge_abi::{AbiBinding, AbiRules, AbiTarget, Signature, TyView};
use forge_ir::*;
use std::collections::HashMap;

struct Target {
    register: u8,
    pointer: u32,
    vector: bool,
}

impl AbiTarget for Target {
    fn register_topology(&self) -> forge_ir::RegTopology {
        // 此测试机器的每个目录项是独立资源；编号相同不表示跨文件别名。
        forge_ir::RegTopology::new((0..self.reg_count()).map(|i| {
            let class = self.reg_class(i);
            let region = forge_ir::RegRegion::new(i, 0, u32::from(class.bits()));
            (
                forge_ir::PReg::new(self.reg_slot(i), class),
                forge_ir::RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.pointer)
    }
    fn isa_name(&self) -> &str {
        "boundary"
    }
    fn reg_count(&self) -> u32 {
        8
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        Some(format!("r{index}"))
    }
    fn reg_class(&self, _: u32) -> RegClass {
        if self.vector {
            RegClass::FPR(u16::from(self.register) * 8)
        } else {
            RegClass::GPR(u16::from(self.register) * 8)
        }
    }
    fn reg_slot(&self, index: u32) -> u32 {
        index
    }
    fn reg_index(&self, _: &str) -> Option<u32> {
        None
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..8).collect()
    }
}

fn abi(types: &TypeContext, wide: TypeId, target: &Target, parameter: bool) -> forge_abi::AbiPlan {
    let slots = if target.vector { "1" } else { r#""register""# };
    // 向量表示属于本测试选择的 ABI 策略，不由目标的 FPR 文件推断。
    let mapping = if target.vector { "vector" } else { "chunks" };
    let rules = AbiRules::from_toml(&format!(r#"
name = "boundary"
stack_align = 1
stack = {{ slot_bytes = 1, first_offset_slots = 0 }}
classify = [{{ when = {{ kind = "int" }}, do = {{ direct = {{ pool = "int", slots = {slots}, mapping = "{mapping}" }} }} }}]
ret_classify = [{{ when = {{ kind = "int" }}, do = {{ direct = {{ pool = "int", slots = {slots}, mapping = "{mapping}" }} }} }}]
"#)).unwrap();
    let binding = AbiBinding::from_toml(
        r#"
isa = "boundary"
conv = "boundary"
[pools]
int = [3, 1, 6, 0, 4, 2, 5, 7]
"#,
    )
    .unwrap();
    let ty = TyView::from_ir_type(&types.borrow(), wide);
    let sig = if parameter {
        Signature::new(vec![("x".into(), ty)], None)
    } else {
        Signature::new(vec![], Some(ty))
    };
    forge_abi::plan_fn(target, &rules, &binding, &sig, None).unwrap()
}

fn mask(bits: u32) -> u128 {
    u128::MAX >> (128 - bits)
}

/// 只映射输入/输出对象与实际大小的 alloca，越界访问立即失败。
/// 调用结果由独立外部载体注入；返回寄存器和调用参数从生成 IR 读取。
fn execute(
    f: &Function,
    params: &[u128],
    call_results: &[u128],
    memory: &mut HashMap<u64, u8>,
) -> (Vec<u128>, Vec<u128>) {
    let mut values: HashMap<Value, u128> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip(params.iter().copied())
        .collect();
    let mut next = 48u64;
    let mut call_args = Vec::new();
    let endian = f.types.borrow().data_layout.endianness;
    for &id in &f.dfg.block(f.entry()).inst_order {
        let inst = f.dfg.inst_data(id);
        if inst.is_tombstone() {
            continue;
        }
        let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
        if matches!(inst.opcode, Opcode::Call | Opcode::CallIndirect) {
            call_args = args[usize::from(inst.opcode == Opcode::CallIndirect)..].to_vec();
            assert_eq!(inst.results.len(), call_results.len());
            values.extend(
                inst.results
                    .iter()
                    .copied()
                    .zip(call_results.iter().copied()),
            );
            continue;
        }
        let value = match inst.opcode {
            Opcode::Alloca => {
                let info = AllocaInfo::decode(&inst.immediates).unwrap();
                let bytes = u64::from(f.types.borrow().allocation_size(info.element)) * info.count;
                let addr = next;
                next += bytes + 1;
                assert!(next < 128);
                for i in 0..bytes {
                    assert!(memory.insert(addr + i, 0xcc).is_none());
                }
                u128::from(addr)
            }
            Opcode::Iconst => {
                f.constants
                    .bits(inst.immediates[0].as_const().unwrap())
                    .unwrap()
                    .bits
            }
            Opcode::Iadd => args[0].wrapping_add(args[1]),
            Opcode::Ishl => args[0] << args[1],
            Opcode::Ushr => args[0] >> args[1],
            Opcode::Band => args[0] & args[1],
            Opcode::Bor => args[0] | args[1],
            Opcode::Copy
            | Opcode::Uextend
            | Opcode::Ireduce
            | Opcode::Inttoptr
            | Opcode::Ptrtoint => args[0],
            Opcode::Load => {
                let size = f
                    .types
                    .borrow()
                    .size_bytes(f.dfg.value_type(inst.results[0]).unwrap());
                let mut result = 0;
                for i in 0..size {
                    let shift = if endian == Endianness::Little {
                        i
                    } else {
                        size - 1 - i
                    } * 8;
                    result |= u128::from(
                        *memory
                            .get(&(args[0] as u64 + u64::from(i)))
                            .expect("out-of-bounds load"),
                    ) << shift;
                }
                result
            }
            Opcode::Store => {
                let size = f
                    .types
                    .borrow()
                    .size_bytes(f.dfg.value_type(inst.operands[0]).unwrap());
                for i in 0..size {
                    let shift = if endian == Endianness::Little {
                        i
                    } else {
                        size - 1 - i
                    } * 8;
                    *memory
                        .get_mut(&(args[1] as u64 + u64::from(i)))
                        .expect("out-of-bounds store") = (args[0] >> shift) as u8;
                }
                continue;
            }
            op => panic!("unsupported interpreter op {op:?}"),
        };
        let out = inst.results[0];
        let ty = f.dfg.value_type(out).unwrap();
        let store = f.types.borrow();
        let bits = store.scalar_bits(ty).unwrap_or(store.size_bytes(ty) * 8);
        assert!(bits <= 128);
        values.insert(out, value & mask(bits));
    }
    (
        f.dfg
            .term_return_values(f.entry())
            .unwrap()
            .iter()
            .map(|v| values[v])
            .collect(),
        call_args,
    )
}

/// 外部载体按对象地址顺序装满，BE 的末段在高位，填充不属于可读取的对象。
fn external_registers(bytes: &[u8], capacity: usize, endian: Endianness) -> Vec<u128> {
    bytes
        .chunks(capacity)
        .map(|chunk| {
            chunk.iter().enumerate().fold(0, |v, (i, byte)| {
                let shift = if endian == Endianness::Little {
                    i
                } else {
                    capacity - i - 1
                } * 8;
                v | (u128::from(*byte) << shift)
            })
        })
        .collect()
}

fn check_boundary(w: u32, register: u8, ptr: u32, bits: u32, endian: Endianness, vector: bool) {
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (ptr / 8, ptr / 8));
    types.borrow_mut().data_layout.endianness = endian;
    let wide = types.int_ty(bits);
    let size = bits.div_ceil(8) as usize;
    let mut bytes: Vec<_> = (0..size).map(|i| (i * 17 + 0x23) as u8).collect();
    if !bits.is_multiple_of(8) {
        let top = if endian == Endianness::Little {
            size - 1
        } else {
            0
        };
        bytes[top] &= (1 << (bits % 8)) - 1;
    }
    let target = Target {
        register,
        pointer: ptr / 8,
        vector,
    };
    let regs = external_registers(&bytes, usize::from(target.register), endian);
    for direction in 0..4 {
        let parameter = direction == 0 || direction == 2;
        let plan = abi(&types, wide, &target, parameter);
        let params = if direction == 0 {
            vec![(wide, "x")]
        } else {
            vec![]
        };
        let returns = if direction == 1 { vec![wide] } else { vec![] };
        let mut b = FunctionBuilder::new(
            "boundary",
            types.clone(),
            FunctionSignature::new(&params, &returns),
        );
        let (_, p) = b.create_entry_block();
        // 注入目标地址，不混入尚未建模的“整数宽于运算字”的 inttoptr 操作。
        let src = b.const_int(128, TypeId::PTR);
        let dst = b.const_int(1, TypeId::PTR);
        let value = match direction {
            0 => p[0],
            1 | 2 => b.load(src, wide),
            _ => b.call(FuncRef::new(0), &[], &[wide])[0],
        };
        match direction {
            0 | 3 => {
                b.store(value, dst);
                b.ret(&[]);
            }
            1 => {
                b.ret(&[value]);
            }
            _ => {
                b.call(FuncRef::new(0), &[value], &[]);
                b.ret(&[]);
            }
        }
        let mut f = b.finish().unwrap();
        let mut edges = plan::AbiEdges::default();
        if direction < 2 {
            if direction == 0 {
                edges.params.push(plan::ParamEdge {
                    index: 0,
                    loc: plan.args[0].clone(),
                });
                agg_param::expand_large_agg_params(&mut f, &edges, &mut Default::default())
                    .unwrap();
            } else {
                edges.ret = Some(plan.ret.clone());
                edges.ret_parts = plan.ret_parts.clone();
                agg_call::expand_large_agg_ret(&mut f, &edges, &mut Default::default(), None)
                    .unwrap();
            }
            edges.entry_plan = Some(plan);
        } else {
            let id = f
                .dfg
                .insts()
                .find(|(_, i)| i.opcode == Opcode::Call)
                .unwrap()
                .0;
            if direction == 2 {
                edges.call_args.push(plan::CallArgEdge {
                    inst: id,
                    index: 0,
                    val: value,
                    loc: plan.args[0].clone(),
                });
            } else {
                edges.call_results.push(plan::CallResultEdge {
                    inst: id,
                    val: value,
                    ret: plan.ret.clone(),
                    parts: plan.ret_parts[0].clone(),
                });
            }
            edges.call_plans.insert(id, plan);
            agg_call::expand_large_agg_call_results(&mut f, &edges, &mut Default::default())
                .unwrap();
            agg_call::expand_agg_call_args(&mut f, &edges, &mut Default::default()).unwrap();
        }
        wide_split::split(&mut f, w).unwrap();
        abi_projection::finish(&f, &edges, false).unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let mut memory = HashMap::new();
        for (i, &byte) in bytes.iter().enumerate() {
            memory.insert(128 + i as u64, byte);
            memory.insert(1 + i as u64, 0xee);
        }
        let (returns, args) = execute(
            &f,
            if direction == 0 { &regs } else { &[] },
            if direction == 3 { &regs } else { &[] },
            &mut memory,
        );
        match direction {
            1 => assert_eq!(returns, regs),
            2 => assert_eq!(args, regs),
            _ => assert_eq!(
                (0..size)
                    .map(|i| memory[&(1 + i as u64)])
                    .collect::<Vec<_>>(),
                bytes
            ),
        }
    }
}

#[test]
fn wide_integer_boundaries_follow_object_bytes_on_all_widths_and_endians() {
    for w in [8, 16, 32, 64] {
        for ptr in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for bits in [w + 1, 2 * w, 3 * w - 1] {
                    for register in [w / 8, w / 16].into_iter().filter(|n| *n != 0) {
                        check_boundary(w, register as u8, ptr, bits, endian, false);
                    }
                }
            }
        }
    }
}

#[test]
fn vector_carrier_is_independent_of_integer_limb_and_pointer_widths() {
    for w in [8, 16, 32, 64] {
        for ptr in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                check_boundary(w, 16, ptr, 128, endian, true);
            }
        }
    }
}
