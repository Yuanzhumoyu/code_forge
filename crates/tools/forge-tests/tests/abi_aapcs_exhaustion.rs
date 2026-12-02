//! 独立 AArch64 调用者/被调方固定 HFA 转栈后的参数位置。
//! 不能仅测试 Forge 自调用：两端共用错误分类也可能得到正确值。
use code_forge::backend::{CompileOptions, CompileSession, CompiledFunction, arm64};
use code_forge::prelude::*;
use forge_tests::exec::qemu_aarch64::{exec_aarch64_code, qemu_aarch64_path};

fn machine_code(words: &[u32], call_word: Option<usize>) -> CompiledFunction {
    let code: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    CompiledFunction {
        target: forge_tests::exec::artifact::target(
            "arm64",
            code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
            &[32, 64],
        ),
        alignment: 4,
        code_size: code.len(),
        code,
        relocations: call_word
            .into_iter()
            .map(|word| code_forge::Relocation {
                endian: code_forge::ir::Endianness::Little,
                offset: word * 4,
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

fn native_caller() -> CompiledFunction {
    let mut words = vec![0xD100_83FF, 0xF900_0FFE]; // sub sp,#32; str lr,[sp,#24]
    // 5 个命名 double 占 d0..d4，剩余三槽不足以装下四成员 HFA。
    words.extend((0..8).map(|reg| 0x9E67_03E0 | reg)); // fmov dN,xzr
    for (i, value) in [1.0f32, 2.0, 3.0, 4.0].into_iter().enumerate() {
        words.push(0x52A0_0009 | ((value.to_bits() >> 16) << 5)); // movz w9,hi,lsl16
        words.push(0xB900_03E9 | ((i as u32) << 10)); // str w9,[sp,#4*i]
    }
    // HFA 占 [sp,sp+16)，后续 double 必须在 [sp+16]，不可占用空闲 d5。
    words.extend([0xD2E8_0389, 0xF900_0BE9, 0xD280_0160]); // 7.0 位图; store; x0=11
    let call = words.len();
    words.extend([0x9400_0000, 0xF940_0FFE, 0x9100_83FF, 0xD65F_03C0]);
    machine_code(&words, Some(call))
}

fn native_callee() -> CompiledFunction {
    machine_code(
        &[
            0xBD40_03E0, // ldr s0,[sp]：首字段
            0xBD40_0FE1, // ldr s1,[sp,#12]：末字段
            0x1E21_2800, // fadd s0,s0,s1
            0x9E38_0009, // fcvtzs x9,s0
            0xFD40_0BE0, // ldr d0,[sp,#16]：尾浮点
            0x9E78_000A, // fcvtzs x10,d0
            0x8B09_0000, // add x0,x0,x9：GP 池不受 FP 耗尽影响
            0x8B0A_0000, // add x0,x0,x10
            0xD65F_03C0,
        ],
        None,
    )
}

fn compile(b: FunctionBuilder, options: &CompileOptions) -> CompiledFunction {
    CompileSession::new(arm64::TargetMachine::new())
        .with_options(options.clone())
        .compile(&b.finish().unwrap())
        .unwrap()
        .function
}

/// 原生调用者分别耗尽 GP/FP 池；末尾 f32、i16 与指针在三个八字节槽中。
/// i16 必须按自身符号位扩展；指针装载后才能读取它指向的对象。
#[test]
fn typed_stack_tail_preserves_float_signed_integer_and_pointer() {
    qemu_aarch64_path().expect("入口栈参数验收需要 qemu-system-aarch64");
    let caller = || {
        machine_code(
            &[
                0xD101_03FF, // sub sp,sp,#64
                0xF900_1FFE, // str lr,[sp,#56]
                0x52A8_1C09, // movz w9,#0x40e0,lsl16 = 7.0f32
                0xB900_03E9, // str w9,[sp]
                0x529F_FF29, // movz w9,#0xfff9 = i16(-7)
                0x7900_13E9, // strh w9,[sp,#8]
                0x9100_63E9, // add x9,sp,#24
                0xF900_0BE9, // str x9,[sp,#16]
                0xD280_01A9, // mov x9,#13
                0xF900_0FE9, // str x9,[sp,#24]
                0x9400_0000, // bl receive
                0xF940_1FFE, // ldr lr,[sp,#56]
                0x9101_03FF, // add sp,sp,#64
                0xD65F_03C0,
            ],
            Some(10),
        )
    };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let mut params = vec![(TypeId::I64, "gp"); 8];
        params.extend([(TypeId::F64, "fp"); 8]);
        params.extend([
            (TypeId::F32, "float"),
            (TypeId::I16, "signed"),
            (TypeId::PTR, "pointer"),
        ]);
        let mut b = FunctionBuilder::new(
            "receive_tail",
            TypeContext::new(),
            FunctionSignature::new(&params, &[TypeId::I64]),
        );
        let (_, p) = b.create_entry_block();
        let float = b.fptosi(p[16], TypeId::I64);
        let signed = b.sextend(p[17], TypeId::I64);
        let object = b.load(p[18], TypeId::I64);
        let sum = b.iadd(float, signed);
        let sum = b.iadd(sum, object);
        b.ret(&[sum]);
        let result =
            exec_aarch64_code(&[(0, caller()), (1, compile(b, &options))], 0, &[]).unwrap();
        assert_eq!(result, 13, "{options:?}");
    }
}

#[test]
fn hfa_stack_fallback_exhausts_fp_for_named_and_variadic_tails() {
    qemu_aarch64_path().expect("AAPCS64 池耗尽验收需要 qemu-system-aarch64");
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        for variadic in [false, true] {
            let types = TypeContext::new();
            let object = types.borrow_mut().struct_anon(vec![TypeId::F32; 4], false);
            let mut params = vec![(TypeId::F64, "fixed"); 5];
            params.push((object, "object"));
            if !variadic {
                params.extend([(TypeId::F64, "float"), (TypeId::I64, "integer")]);
            }
            let signature = FunctionSignature::new(&params, &[TypeId::I64]).with_variadic(variadic);
            let mut b = FunctionBuilder::new("receive", types, signature);
            let (_, args) = b.create_entry_block();
            let first = b.extract_value(args[5], 0);
            let last = b.extract_value(args[5], 3);
            let sum = b.fadd(first, last);
            let sum = b.fptosi(sum, TypeId::I64);
            let (float, integer) = if variadic {
                let ap = b.va_start();
                (b.va_arg(ap, TypeId::F64), b.va_arg(ap, TypeId::I64))
            } else {
                (args[6], args[7])
            };
            let float = b.fptosi(float, TypeId::I64);
            let sum = b.iadd(sum, float);
            let sum = b.iadd(sum, integer);
            b.ret(&[sum]);
            let result =
                exec_aarch64_code(&[(0, native_caller()), (1, compile(b, &options))], 0, &[])
                    .unwrap();
            assert_eq!(result, 23, "variadic={variadic}, {options:?}");
        }
        let types = TypeContext::new();
        let object = types.borrow_mut().struct_anon(vec![TypeId::F32; 4], false);
        let mut b =
            FunctionBuilder::new("send", types, FunctionSignature::new(&[], &[TypeId::I64]));
        b.create_entry_block();
        let mut aggregate = b.undef(object);
        for i in 0..4 {
            let value = b.constant((i + 1) as f32);
            aggregate = b.insert_value(aggregate, value, i);
        }
        let mut args = vec![b.constant(0.0f64); 5];
        args.extend([aggregate, b.constant(7.0f64), b.constant(11i64)]);
        let value = b.call(FuncRef::new(1), &args, &[TypeId::I64])[0];
        b.ret(&[value]);
        let result =
            exec_aarch64_code(&[(0, compile(b, &options)), (1, native_callee())], 0, &[]).unwrap();
        assert_eq!(result, 23, "Forge caller, {options:?}");
    }
}
