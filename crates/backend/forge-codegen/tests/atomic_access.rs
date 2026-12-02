//! 原子访问的机器契约：值宽决定访问范围，宿主和地址宽不能把它扩成一个机器字。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir::*;

mod common;

#[test]
fn riscv_rejects_cas_without_an_exact_access_width() {
    for bits in [8, 16] {
        let types = TypeContext::new();
        let ty = types.int_ty(bits);
        let mut b = FunctionBuilder::new(
            "cas",
            types,
            FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "expected"), (ty, "new")], &[ty]),
        );
        let (_, p) = b.create_entry_block();
        let old = b.cmpxchg(
            p[0],
            p[1],
            p[2],
            Ordering::SequentiallyConsistent,
            Ordering::Acquire,
            false,
        );
        b.ret(&[old]);
        let error =
            CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                .with_options(CompileOptions::off().with_target_features(
                    forge_codegen::TargetFeatures::from_names(["a"]).unwrap(),
                ))
                .compile(&b.finish().unwrap())
                .unwrap_err();
        assert!(error.to_string().contains("Cmpxchg"), "{bits}: {error}");
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn jit_atomic_rmw_preserves_narrow_values_and_adjacent_bytes() {
    for bits in [8u32, 16, 32, 64] {
        for operation in [
            AtomicRmwOp::Add,
            AtomicRmwOp::Sub,
            AtomicRmwOp::Xchg,
            AtomicRmwOp::And,
            AtomicRmwOp::Nand,
            AtomicRmwOp::Or,
            AtomicRmwOp::Xor,
            AtomicRmwOp::Max,
            AtomicRmwOp::Min,
            AtomicRmwOp::Umax,
            AtomicRmwOp::Umin,
        ] {
            let types = TypeContext::new();
            let ty = types.int_ty(bits);
            let mut b = FunctionBuilder::new(
                "rmw_matrix",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "v")], &[ty]),
            );
            let (_, p) = b.create_entry_block();
            let old = b.atomic_rmw(operation, p[0], p[1], Ordering::SequentiallyConsistent);
            b.ret(&[old]);
            let f = b.finish().unwrap();
            let compiled = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .compile(&f)
                .unwrap()
                .function;
            let memory = forge_isa_runtime::ExecutableMemory::new(&compiled.code).unwrap();
            let mut data = [0xababababababababu64; 3];
            let ptr = data[1..].as_mut_ptr().cast::<u8>();
            let input = 0x123456789abcdef0u64;
            let mask = u64::MAX >> (64 - bits);
            let before = data[1] & mask;
            // SAFETY: ABI 对应访问宽度，对象对齐/大小足够且执行期间没有并发访问。
            let actual = unsafe {
                match bits {
                    8 => {
                        let f: unsafe extern "C" fn(*mut u8, u8) -> u8 = memory.get_fn(0).unwrap();
                        u64::from(f(ptr, input as u8))
                    }
                    16 => {
                        let f: unsafe extern "C" fn(*mut u8, u16) -> u16 =
                            memory.get_fn(0).unwrap();
                        u64::from(f(ptr, input as u16))
                    }
                    32 => {
                        let f: unsafe extern "C" fn(*mut u8, u32) -> u32 =
                            memory.get_fn(0).unwrap();
                        u64::from(f(ptr, input as u32))
                    }
                    64 => {
                        let f: unsafe extern "C" fn(*mut u8, u64) -> u64 =
                            memory.get_fn(0).unwrap();
                        f(ptr, input)
                    }
                    _ => unreachable!(),
                }
            };
            assert_eq!(
                actual, before,
                "{operation:?}/{bits}, code={:02x?}",
                compiled.code
            );
            let v = input & mask;
            let signed = |n: u64| ((n << (64 - bits)) as i64) >> (64 - bits);
            let new = match operation {
                AtomicRmwOp::Add => before.wrapping_add(v),
                AtomicRmwOp::Sub => before.wrapping_sub(v),
                AtomicRmwOp::Xchg => v,
                AtomicRmwOp::And => before & v,
                AtomicRmwOp::Nand => !(before & v),
                AtomicRmwOp::Or => before | v,
                AtomicRmwOp::Xor => before ^ v,
                AtomicRmwOp::Max => {
                    if signed(before) > signed(v) {
                        before
                    } else {
                        v
                    }
                }
                AtomicRmwOp::Min => {
                    if signed(before) < signed(v) {
                        before
                    } else {
                        v
                    }
                }
                AtomicRmwOp::Umax => before.max(v),
                AtomicRmwOp::Umin => before.min(v),
                _ => unreachable!(),
            } & mask;
            assert_eq!(
                data,
                [
                    0xabababababababab,
                    (0xabababababababab & !mask) | new,
                    0xabababababababab
                ],
                "{operation:?}/{bits}"
            );
        }
    }
}

#[test]
fn small_register_isas_do_not_substitute_plain_accesses_for_atomics() {
    use forge_codegen::TargetMachine;
    fn check<M: TargetMachine>(machine: M, pointer_bits: u32) {
        let types = TypeContext::new();
        let mut layout = DataLayout::default();
        layout
            .pointer_layout
            .insert(0, (pointer_bits / 8, pointer_bits / 8));
        types.borrow_mut().set_data_layout(layout);
        let mut b = FunctionBuilder::new(
            "load",
            types.clone(),
            FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I8]),
        );
        let (_, params) = b.create_entry_block();
        let value = b.atomic_load(
            params[0],
            TypeId::I8,
            AtomicAccess::new(Ordering::Monotonic, 1),
        );
        b.ret(&[value]);
        let function = b.finish().unwrap();
        let inst = function
            .dfg
            .insts()
            .find(|(_, inst)| inst.opcode == Opcode::AtomicLoad)
            .unwrap()
            .1;
        let mut ctx = forge_codegen::LowerCtx::new();
        ctx.type_store = Some(types.borrow());
        ctx.current_atomic = inst.atomic_info().unwrap();
        ctx.addr_class = machine.reg_info().addr_class();
        ctx.value_gpr_class = machine.reg_info().value_gpr_class();
        let address = ctx.alloc_xreg(ctx.addr_class);
        let output = ctx.alloc_xreg(ctx.value_gpr_class);
        ctx.set_value_desc(address, TypeId::PTR);
        ctx.set_value_desc(output, TypeId::I8);
        let error = machine
            .lowering()
            .lower_inst(&inst.opcode, &[address], &[output], &mut ctx)
            .unwrap_err();
        assert!(error.to_string().contains("AtomicLoad"), "{error}");
    }
    // 真实生成的 8/16 位寄存器 ISA：缺原子指令必须报错，不借普通 Load 规则。
    check(common::demo8::TargetMachine::new(), 8);
    check(common::demo16::TargetMachine::new(), 16);
}

#[test]
fn pointer_atomic_selection_uses_target_layout_at_every_width() {
    use forge_codegen::TargetMachine;
    let machine = forge_codegen::arm64::TargetMachine::new();
    for bits in [8u32, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let types = TypeContext::new();
            let mut layout = DataLayout {
                endianness: endian,
                ..DataLayout::default()
            };
            layout.pointer_layout.insert(0, (bits / 8, bits / 8));
            types.borrow_mut().set_data_layout(layout);
            let mut b = FunctionBuilder::new(
                "pointer_load",
                types.clone(),
                FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::PTR]),
            );
            let (_, p) = b.create_entry_block();
            let value = b.atomic_load(
                p[0],
                TypeId::PTR,
                AtomicAccess::new(Ordering::Acquire, bits / 8),
            );
            b.ret(&[value]);
            let function = b.finish().unwrap();
            let inst = function
                .dfg
                .insts()
                .find(|(_, i)| i.opcode == Opcode::AtomicLoad)
                .unwrap()
                .1;
            let mut ctx = forge_codegen::LowerCtx::new();
            ctx.type_store = Some(types.borrow());
            ctx.current_atomic = inst.atomic_info().unwrap();
            let address = ctx.alloc_xreg(ctx.addr_class);
            let output = ctx.alloc_xreg(ctx.value_gpr_class);
            ctx.set_value_desc(address, TypeId::PTR);
            ctx.set_value_desc(output, TypeId::PTR);
            let packet = machine
                .lowering()
                .lower_inst(&inst.opcode, &[address], &[output], &mut ctx)
                .unwrap();
            assert_eq!(packet.insts.len(), 1);
            let code = forge_codegen::arm64::encode(&packet.insts[0]).unwrap();
            let word = u32::from_le_bytes(code.try_into().unwrap());
            assert_eq!(word >> 30, (bits / 8).ilog2(), "{bits}/{endian:?}");
        }
    }
    // 此测试只证明目标布局驱动指令选择；没有把 A64 当成 32 位执行后端。
}

fn access(bits: u16, ordering: Ordering, store: bool) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(u32::from(bits));
    let signature = FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "v")], &[ty]);
    let mut b = FunctionBuilder::new("atomic_access", types, signature);
    let (_, p) = b.create_entry_block();
    if store {
        b.atomic_store(p[1], p[0], AtomicAccess::new(ordering, u32::from(bits / 8)));
    }
    let value = b.atomic_load(
        p[0],
        ty,
        AtomicAccess::new(
            if store { Ordering::Monotonic } else { ordering },
            u32::from(bits / 8),
        ),
    );
    b.ret(&[value]);
    b.finish().unwrap()
}

#[test]
fn aarch64_atomic_accesses_match_llvm_encodings() {
    // LLVM clang --target=aarch64-none-elf: r0 数据，x1 地址。
    // 同时检查 decode/encode，避免新编码只在生成器内部自洽。
    for (asm, word) in [
        ("ldarb w0, [x1]", 0x08dffc20u32),
        ("ldarh w0, [x1]", 0x48dffc20),
        ("ldar w0, [x1]", 0x88dffc20),
        ("ldar x0, [x1]", 0xc8dffc20),
        ("stlrb w0, [x1]", 0x089ffc20),
        ("stlrh w0, [x1]", 0x489ffc20),
        ("stlr w0, [x1]", 0x889ffc20),
        ("stlr x0, [x1]", 0xc89ffc20),
        ("dmb ish", 0xd5033bbf),
    ] {
        use forge_codegen::arm64::{assemble, decode, encode};
        let actual = encode(&assemble(asm).unwrap()).unwrap();
        assert_eq!(actual, word.to_le_bytes(), "{asm}");
        let (decoded, consumed) = decode(&actual).unwrap();
        assert_eq!(consumed, 4);
        assert_eq!(encode(&decoded).unwrap(), actual);
    }
    let session = CompileSession::new(forge_codegen::arm64::TargetMachine::new());
    for (bits, base) in [
        (8, 0x08000000),
        (16, 0x48000000),
        (32, 0x88000000),
        (64, 0xc8000000),
    ] {
        let code = session
            .compile(&access(bits, Ordering::SequentiallyConsistent, true))
            .unwrap()
            .function
            .code;
        let words: Vec<_> = code
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        assert!(
            words.iter().any(|w| w & 0xfffffc00 == base | 0x00dffc00),
            "missing exact LDAR {bits}: {words:x?}"
        );
        assert!(
            words.iter().any(|w| w & 0xfffffc00 == base | 0x009ffc00),
            "missing exact STLR {bits}: {words:x?}"
        );
    }
}

#[test]
fn aarch64_cas_uses_exact_width_and_preserves_feature_isolation() {
    let options = CompileOptions::off().with_verify(forge_codegen::VerifyLevel::Off);
    let baseline = CompileSession::new(forge_codegen::arm64::TargetMachine::new())
        .with_options(options.clone());
    let lse = CompileSession::new(forge_codegen::arm64::TargetMachine::new()).with_options(
        options.with_target_features(forge_codegen::TargetFeatures::from_names(["lse"]).unwrap()),
    );
    use Ordering::{Acquire, AcquireRelease, Monotonic, Release, SequentiallyConsistent};
    for (bits, size) in [(8, 0), (16, 1), (32, 2), (64, 3)] {
        for (success, failure, acquire, release) in [
            (Monotonic, Monotonic, false, false),
            (Acquire, Monotonic, true, false),
            (Release, Monotonic, false, true),
            (AcquireRelease, Acquire, true, true),
            (SequentiallyConsistent, SequentiallyConsistent, true, true),
            (Release, Acquire, true, true),
        ] {
            let types = TypeContext::new();
            let ty = types.int_ty(bits);
            let mut b = FunctionBuilder::new(
                "cas",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "expected"), (ty, "new")], &[ty]),
            );
            let (_, p) = b.create_entry_block();
            let old = b.cmpxchg(p[0], p[1], p[2], success, failure, true);
            b.ret(&[old]);
            let function = b.finish().unwrap();
            // 同一输入轮流走 LSE 和基线。LSE 只产出旧值，不设置条件码；产物必须保留能力要求。
            for (session, has_lse) in [(&lse, true), (&baseline, false)] {
                let artifact = session.compile(&function).unwrap();
                assert_eq!(
                    artifact
                        .signature
                        .target
                        .features()
                        .names()
                        .any(|s| s == "lse"),
                    has_lse
                );
                let words: Vec<_> = artifact
                    .function
                    .code
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| u32::from_le_bytes(*bytes))
                    .collect();
                let casal = (size << 30) | 0x08e0_fc00;
                assert_eq!(
                    words.iter().any(|w| w & 0xffe0_fc00 == casal),
                    has_lse,
                    "{bits} {words:x?}"
                );
                assert!(
                    !words.iter().any(|w| w & 0x7fe0_0c00 == 0x1a80_0000),
                    "unexpected CSEL: {words:x?}"
                );
                if !has_lse {
                    // 独立 LLVM 编码：整段必须连续，比较失败跳到 CLREX，独占写失败回到读，
                    // 不能在循环里引入栈访存，也不能把失败的 acquire 错套到 release 位。
                    let exclusive = [
                        (size << 30) | 0x085f_7d2c | (u32::from(acquire) << 15),
                        0xca0a_018d,
                        0xb500_006d,
                        (size << 30) | 0x080d_7d2b | (u32::from(release) << 15),
                        0x35ff_ff8d,
                        0xd503_3f5f,
                    ];
                    assert!(
                        words.windows(exclusive.len()).any(|w| w == exclusive),
                        "{bits}/{success:?}/{failure:?}: {words:x?}"
                    );
                }
            }
        }
    }
}

#[test]
fn x86_seqcst_stores_emit_a_store_load_barrier() {
    let session = CompileSession::new(forge_codegen::x86::TargetMachine::new());
    for bits in [8, 16, 32, 64] {
        for (order, barrier) in [
            (Ordering::Monotonic, false),
            (Ordering::Release, false),
            (Ordering::SequentiallyConsistent, true),
        ] {
            let code = session
                .compile(&access(bits, order, true))
                .unwrap()
                .function
                .code;
            assert_eq!(
                code.windows(3).any(|w| w == [0x0f, 0xae, 0xf0]),
                barrier,
                "{bits}/{order:?}: {code:x?}"
            );
        }
    }
}

#[test]
fn riscv_atomic_accesses_keep_exact_width_between_full_barriers() {
    let session = CompileSession::new(forge_codegen::riscv64::TargetMachine::new());
    for (bits, load_kind, store_kind) in [(8, 4, 0), (16, 5, 1), (32, 2, 2), (64, 3, 3)] {
        for order in [
            Ordering::Unordered,
            Ordering::Monotonic,
            Ordering::Release,
            Ordering::SequentiallyConsistent,
        ] {
            let artifact = session.compile(&access(bits, order, true)).unwrap();
            let words: Vec<_> = artifact
                .function
                .code
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| u32::from_le_bytes(*bytes))
                .collect();
            // 独立读取 RISC-V 指令格式，不调用生产 decode/encode 互相佐证。
            // FENCE iorw,iorw = 0x0ff0000f；中间访问的零偏移及 funct3 钉住对象宽度。
            for (opcode, kind, offset_mask) in [
                (0x03, load_kind, 0xfff0_0000),
                (0x23, store_kind, 0xfe00_0f80),
            ] {
                assert!(
                    words.windows(3).any(|sequence| {
                        sequence[0] == 0x0ff0_000f
                            && sequence[2] == 0x0ff0_000f
                            && (sequence[1] & 0x707f) == (opcode | (kind << 12))
                            && sequence[1] & offset_mask == 0
                    }),
                    "{bits}/{order:?}: 缺少完整屏障包围的精确访问 {words:x?}"
                );
            }
        }
    }
}

#[test]
fn unsupported_atomic_widths_and_alignments_are_rejected() {
    for bits in [128, 32] {
        let mut function = access(bits, Ordering::Monotonic, false);
        if bits == 32 {
            let ids: Vec<_> = function
                .dfg
                .insts()
                .filter(|(_, inst)| inst.opcode == Opcode::AtomicLoad)
                .map(|(id, _)| id)
                .collect();
            for id in ids {
                function.dfg.inst_mut(id).set_atomic_align(1);
            }
        }
        // 关闭可选验证也必须失败，不能把不支持的原子拆字或扩大访存。
        let options = CompileOptions::off().with_verify(forge_codegen::VerifyLevel::Off);
        assert!(
            CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options.clone())
                .compile(&function)
                .is_err()
        );
        assert!(
            CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                .with_options(options.clone())
                .compile(&function)
                .is_err()
        );
        assert!(
            CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                .with_options(options)
                .compile(&function)
                .is_err()
        );
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn jit_narrow_accesses_preserve_adjacent_bytes() {
    use forge_opt::OptimizationLevel;
    for bits in [8, 16, 32, 64] {
        for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
            let session = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(CompileOptions::speed(level));
            let function = session
                .compile(&access(bits, Ordering::SequentiallyConsistent, true))
                .unwrap();
            let memory = forge_isa_runtime::ExecutableMemory::new(&function.function.code).unwrap();
            let mut data = [0xababababababababu64; 3];
            let ptr = data[1..].as_mut_ptr().cast::<u8>();
            let value = 0x123456789abcdef0u64;
            // SAFETY: 每档签名与 IR 一致，传入自然对齐且至少 8 字节的可写对象，
            // 没有并发非原子访问；代码和数据都存活到调用结束。
            let actual = unsafe {
                match bits {
                    8 => {
                        let f: unsafe extern "C" fn(*mut u8, u8) -> u8 = memory.get_fn(0).unwrap();
                        f(ptr, value as u8) as u64
                    }
                    16 => {
                        let f: unsafe extern "C" fn(*mut u8, u16) -> u16 =
                            memory.get_fn(0).unwrap();
                        f(ptr, value as u16) as u64
                    }
                    32 => {
                        let f: unsafe extern "C" fn(*mut u8, u32) -> u32 =
                            memory.get_fn(0).unwrap();
                        f(ptr, value as u32) as u64
                    }
                    64 => {
                        let f: unsafe extern "C" fn(*mut u8, u64) -> u64 =
                            memory.get_fn(0).unwrap();
                        f(ptr, value)
                    }
                    _ => unreachable!(),
                }
            };
            let mask = u64::MAX >> (64 - bits);
            assert_eq!(actual, value & mask);
            assert_eq!(
                data,
                [
                    0xabababababababab,
                    (0xabababababababab & !mask) | (value & mask),
                    0xabababababababab
                ]
            );
        }
    }
}
