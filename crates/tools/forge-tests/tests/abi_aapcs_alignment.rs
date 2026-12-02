//! 独立 AArch64 机器码固定参数位置，避免 Forge 两侧共享错误分配而自洽。
use code_forge::backend::{CompileOptions, CompileSession, CompiledFunction, arm64};
use code_forge::prelude::*;
use forge_tests::exec::qemu_aarch64::{exec_aarch64_code, qemu_aarch64_path};

fn code(words: Vec<u32>, call: Option<usize>) -> CompiledFunction {
    let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    CompiledFunction {
        target: forge_tests::exec::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code_size: bytes.len(),
        code: bytes,
        relocations: call
            .into_iter()
            .map(|i| code_forge::Relocation {
                endian: code_forge::ir::Endianness::Little,
                offset: i * 4,
                kind: code_forge::RelocKind::relative(4, 0),
                symbol: code_forge::SymbolRef::Function(FuncRef::new(1)),
                addend: 0,
                reloc: "".into(),
            })
            .collect(),
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn mov(reg: u32, value: u32) -> u32 {
    0xD280_0000 | value << 5 | reg
}

fn native_caller(prefix: usize, start: usize) -> CompiledFunction {
    let mut words = vec![0xD100_83FF, 0xF900_0FFE]; // 32B 参数区，LR 在 +24
    // 未使用寄存器放毒值，错误的奇数槽选择不能碰巧读到零。
    words.extend((0..8).map(|reg| mov(reg, 90 + reg)));
    if prefix == 7 {
        words.extend([
            mov(9, 7),
            0xF900_03E9,
            mov(9, 13),
            0xF900_07E9,
            mov(9, 11),
            0xF900_0BE9,
        ]);
    } else {
        words.extend([mov(start as u32, 7), mov(start as u32 + 1, 13)]);
        if start + 2 < 8 {
            words.push(mov(start as u32 + 2, 11));
        } else {
            words.extend([mov(9, 11), 0xF900_03E9]);
        }
    }
    let call = words.len();
    words.extend([0x9400_0000, 0xF940_0FFE, 0x9100_83FF, 0xD65F_03C0]);
    code(words, Some(call))
}

fn native_callee(prefix: usize, start: usize) -> CompiledFunction {
    let words = if prefix == 7 {
        vec![
            0xF940_03E9,
            0xF940_07EA,
            0xF940_0BEB,
            0x8B0A_0120,
            0x8B0B_0000,
            0xD65F_03C0,
        ]
    } else {
        // add x0,x[start],x[start+1]；尾值用 x[start+2] 或栈上首槽。
        let mut w = vec![0x8B00_0000 | ((start as u32 + 1) << 16) | ((start as u32) << 5)];
        if start + 2 < 8 {
            w.push(0x8B00_0000 | ((start as u32 + 2) << 16));
        } else {
            w.extend([0xF940_03E9, 0x8B09_0000]);
        }
        w.push(0xD65F_03C0);
        w
    };
    code(words, None)
}

fn compile(b: FunctionBuilder, options: &CompileOptions) -> CompiledFunction {
    CompileSession::new(arm64::TargetMachine::new())
        .with_options(options.clone())
        .compile(&b.finish().unwrap())
        .unwrap()
        .function
}

/// shape=0：自然对齐 16 的 i128；1：含 i128 的自然聚合；2：自身过对齐的 i64 对。
/// 第三类自然对齐只有 8，不跳过奇数槽；前两类必须从偶数槽开始。
#[test]
fn aligned_arguments_and_overaligned_objects_interoperate() {
    qemu_aarch64_path().expect("AAPCS64 对齐验收需要 qemu-system-aarch64");
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        for shape in [0, 1, 2] {
            for prefix in [1, 5, 7] {
                // 7 个前缀后的 8 对齐聚合涉及 AAPCS64 的整块转栈，不混入奇数槽特例。
                let start = if shape == 2 { prefix } else { prefix + 1 };
                let types = TypeContext::new();
                let object = match shape {
                    0 => TypeId::I128,
                    1 => types.borrow_mut().struct_anon(vec![TypeId::I128], false),
                    _ => {
                        types.borrow_mut().data_layout.aggregate_align = 16;
                        types
                            .borrow_mut()
                            .struct_anon(vec![TypeId::I64, TypeId::I64], false)
                    }
                };
                for variadic in [false, true] {
                    let mut params = vec![(TypeId::I64, "head"); prefix];
                    params.push((object, "object"));
                    if !variadic {
                        params.push((TypeId::I64, "tail"));
                    }
                    let mut b = FunctionBuilder::new(
                        format!("receive_{shape}_{prefix}_{variadic}"),
                        types.clone(),
                        FunctionSignature::new(&params, &[TypeId::I64]).with_variadic(variadic),
                    );
                    let (_, p) = b.create_entry_block();
                    let (low, high) = if shape == 2 {
                        (b.extract_value(p[prefix], 0), b.extract_value(p[prefix], 1))
                    } else {
                        let value = if shape == 1 {
                            b.extract_value(p[prefix], 0)
                        } else {
                            p[prefix]
                        };
                        let low = b.ireduce(value, TypeId::I64);
                        let shift = b.const_int(64, TypeId::I128);
                        let high = b.ushr(value, shift);
                        (low, b.ireduce(high, TypeId::I64))
                    };
                    let sum = b.iadd(low, high);
                    // va_start 必须计入跳过的奇数槽；整对象落栈后则越过命名对象。
                    let tail = if variadic {
                        let ap = b.va_start();
                        b.va_arg(ap, TypeId::I64)
                    } else {
                        p[prefix + 1]
                    };
                    let sum = b.iadd(sum, tail);
                    b.ret(&[sum]);
                    let got = exec_aarch64_code(
                        &[(0, native_caller(prefix, start)), (1, compile(b, &options))],
                        0,
                        &[],
                    )
                    .unwrap();
                    assert_eq!(
                        got, 31,
                        "receiver shape={shape}, prefix={prefix}, variadic={variadic}, {options:?}"
                    );
                }

                let mut b = FunctionBuilder::new(
                    "send",
                    types,
                    FunctionSignature::new(&[], &[TypeId::I64]),
                );
                b.create_entry_block();
                let slot = b.alloca(object, 1);
                let low = b.constant(7i64);
                b.store(low, slot);
                let off = b.constant(8i64);
                let high_addr = b.iadd(slot, off);
                let high = b.constant(13i64);
                b.store(high, high_addr);
                let value = b.load(slot, object);
                let mut args = vec![b.constant(0i64); prefix];
                args.extend([value, b.constant(11i64)]);
                let result = b.call(FuncRef::new(1), &args, &[TypeId::I64])[0];
                b.ret(&[result]);
                let got = exec_aarch64_code(
                    &[(0, compile(b, &options)), (1, native_callee(prefix, start))],
                    0,
                    &[],
                )
                .unwrap();
                assert_eq!(
                    got, 31,
                    "caller shape={shape}, prefix={prefix}, {options:?}"
                );
            }
        }
    }
}

/// 两肢值故意不同，按 low + 2*high 验证 x0/x1 顺序，避免交换后加和仍通过。
#[test]
fn integer_pair_returns_interoperate_in_both_directions() {
    qemu_aarch64_path().expect("AAPCS64 宽整数返回验收需要 qemu-system-aarch64");
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let mut b = FunctionBuilder::new(
            "return_i128",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I128]),
        );
        b.create_entry_block();
        let result = b.const_int((13i128 << 64) | 7, TypeId::I128);
        b.ret(&[result]);
        let caller = code(
            vec![
                0xD100_43FF, // sub sp,sp,#16
                0xF900_07FE, // str lr,[sp,#8]
                0x9400_0000, // bl return_i128
                0x8B01_0400, // add x0,x0,x1,lsl #1
                0xF940_07FE,
                0x9100_43FF,
                0xD65F_03C0,
            ],
            Some(2),
        );
        let got = exec_aarch64_code(&[(0, caller), (1, compile(b, &options))], 0, &[]).unwrap();
        assert_eq!(got, 33, "Forge return, {options:?}");

        let mut b = FunctionBuilder::new(
            "call_i128",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        b.create_entry_block();
        let value = b.call(FuncRef::new(1), &[], &[TypeId::I128])[0];
        let low = b.ireduce(value, TypeId::I64);
        let shift = b.const_int(64, TypeId::I128);
        let high = b.ushr(value, shift);
        let high = b.ireduce(high, TypeId::I64);
        let twice = b.iadd(high, high);
        let sum = b.iadd(low, twice);
        b.ret(&[sum]);
        let callee = code(vec![mov(0, 7), mov(1, 13), 0xD65F_03C0], None);
        let got = exec_aarch64_code(&[(0, compile(b, &options)), (1, callee)], 0, &[]).unwrap();
        assert_eq!(got, 33, "native return, {options:?}");
    }
}

/// 独立调用者保护自己的 X18/LR 后在 X18 放入全宽哨兵。被测函数同时接收
/// 40 个不同的活跃整数，必须真的产生溢出，不能用一个没有栈槽的叶函数代替。
#[test]
fn platform_register_survives_spill_pressure() {
    const N: u32 = 40;
    let arg = |i: u32| 3 * i + 7;
    let area = (N - 8) * 8;
    let mut w = vec![0xD100_43FF, 0xF900_03F2, 0xF900_07FE]; // 保存 X18 与 LR
    w.push(0xD100_03FF | (area << 10)); // sub sp,sp,#area，保持 16 字节对齐
    for i in 0..N {
        if i < 8 {
            w.push(mov(i, arg(i)));
        } else {
            w.extend([mov(9, arg(i)), 0xF900_03E9 | ((i - 8) << 10)]);
        }
    }
    // movn X18,#0x1357；高位非零，借用 W18 的零扩展写入也会被识别。
    let sentinel = 0x9280_0000 | (0x1357 << 5);
    w.push(sentinel | 18);
    let call = w.len();
    w.extend([
        0x9400_0000,
        sentinel | 9,
        0xEB09_025F, // bl forge；cmp x18,x9
        0x9A9F_0000, // csel x0,x0,xzr,eq：哨兵不符时只返回零
        0x9100_03FF | (area << 10),
        0xF940_03F2,
        0xF940_07FE,
        0x9100_43FF,
        0xD65F_03C0,
    ]);
    let caller = code(w, Some(call));
    let mut b = FunctionBuilder::new(
        "pressure",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I64, "arg"); N as usize], &[TypeId::I64]),
    );
    let (_, inputs) = b.create_entry_block();
    let factor = b.constant(33i64);
    let mut sum = b.constant(1i64);
    for input in inputs.into_iter().rev() {
        let product = b.imul(sum, factor);
        sum = b.iadd(product, input);
    }
    b.ret(&[sum]);
    let func = b.finish().unwrap();
    let expected = (0..N)
        .rev()
        .fold(1_u64, |s, i| s.wrapping_mul(33).wrapping_add(arg(i).into()));
    assert_ne!(expected, 0);
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let (artifact, alloc) = CompileSession::new(arm64::TargetMachine::new())
            .with_options(options.clone())
            .compile_with_alloc(&func)
            .unwrap();
        assert!(
            alloc.spill_slots.iter().any(Option::is_some),
            "未触及溢出路径：{options:?}"
        );
        let got =
            exec_aarch64_code(&[(0, caller.clone()), (1, artifact.function)], 0, &[]).unwrap();
        assert_eq!(got, expected, "X18 或参数值被破坏：{options:?}");
    }
}
