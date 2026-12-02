use super::*;
use std::collections::HashMap;

fn build(word: u32, endian: Endianness, fmt: FloatFmt) -> Function {
    let types = TypeContext::new();
    let ty = types.float_ty_fmt(fmt);
    let mut b = FunctionBuilder::new(
        "fma-model",
        types,
        FunctionSignature::new(
            &[
                (TypeId::PTR, "x"),
                (TypeId::PTR, "y"),
                (TypeId::PTR, "z"),
                (TypeId::PTR, "out"),
            ],
            &[],
        ),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (word / 8, word / 8));
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let [x, y, z] = [p[0], p[1], p[2]].map(|p| b.fload(p, ty));
    let result = b.fma(x, y, z);
    b.fstore(result, p[3]);
    b.ret(&[]);
    b.finish().unwrap()
}

fn decode(raw: u64, fmt: FloatFmt) -> Option<(Big, i32)> {
    let m = u32::from(fmt.mant_bits);
    let exp_mask = (1u64 << fmt.exp_bits) - 1;
    let exponent = (raw >> m) & exp_mask;
    if exponent == exp_mask {
        return None;
    }
    let mut mantissa =
        Big::from_u64((raw & ((1u64 << m) - 1)) + if exponent == 0 { 0 } else { 1u64 << m });
    if raw >> (fmt.total_bits() - 1) != 0 {
        mantissa = -mantissa;
    }
    Some((
        mantissa,
        exponent.max(1) as i32 - ((1i32 << (fmt.exp_bits - 1)) - 1) - m as i32,
    ))
}

/// 独立参照保存整个精确和，再对目标格式的单调正数目录做最近邻搜索。
/// 不复制生产算法的固定工作宽度、sticky、抵消校正或位打包舍入步骤。
fn expected(args: [u64; 3], fmt: FloatFmt) -> (u64, bool) {
    let m = u32::from(fmt.mant_bits);
    let sign_mask = 1u64 << (fmt.total_bits() - 1);
    let infinity = ((1u64 << fmt.exp_bits) - 1) << m;
    let decoded = args.map(|raw| decode(raw, fmt));
    let [Some((x, xe)), Some((y, ye)), Some((z, ze))] = decoded else {
        let mut prod_sign = (args[0] ^ args[1]) & sign_mask;
        let is_nan = |raw| raw & !sign_mask > infinity;
        let is_inf = |raw| raw & !sign_mask == infinity;
        let is_zero = |raw| raw & !sign_mask == 0;
        let prod_inf = is_inf(args[0]) || is_inf(args[1]);
        let nan = args.into_iter().any(is_nan)
            || (prod_inf && (is_zero(args[0]) || is_zero(args[1])))
            || (prod_inf && is_inf(args[2]) && prod_sign != args[2] & sign_mask);
        if !prod_inf {
            prod_sign = args[2] & sign_mask;
        }
        return (infinity | prod_sign, nan);
    };
    let min_lsb = 1 - ((1i32 << (fmt.exp_bits - 1)) - 1) - m as i32;
    let base = (xe + ye).min(ze).min(min_lsb);
    let exact = ((x * y) << (xe + ye - base) as usize) + (z << (ze - base) as usize);
    let negative = if exact.is_zero() {
        ((args[0] ^ args[1]) & args[2] & sign_mask) != 0
    } else {
        exact < Big::S_ZERO
    };
    let exact = exact.abs();
    let value = |raw| {
        let (mantissa, exp) = decode(raw, fmt).unwrap();
        mantissa << (exp - base) as usize
    };
    let maximum = value(infinity - 1);
    let next_exp = ((1i32 << fmt.exp_bits) - 1) - ((1i32 << (fmt.exp_bits - 1)) - 1) - m as i32;
    let next = Big::from_u64(1) << (m as usize + (next_exp - base) as usize);
    let threshold = (maximum + next) >> 1usize;
    let magnitude = if exact >= threshold {
        infinity
    } else {
        let (mut lo, mut hi) = (0, infinity);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if value(mid) < exact {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            0
        } else if lo == infinity {
            lo - 1
        } else {
            let below = exact.clone() - value(lo - 1);
            let above = value(lo) - exact;
            if below < above || (below == above && (lo - 1) & 1 == 0) {
                lo - 1
            } else {
                lo
            }
        }
    };
    (magnitude | if negative { sign_mask } else { 0 }, false)
}

fn execute(f: &Function, fmt: FloatFmt, args: [u64; 3]) -> u64 {
    let size = u32::from(fmt.total_bits()).div_ceil(8);
    let endian = f.types.borrow().data_layout.endianness;
    let offset = |i| {
        if endian == Endianness::Little {
            i
        } else {
            size - 1 - i
        }
    };
    let mut memory = HashMap::new();
    for (base, bits) in [160, 176, 192, 208]
        .into_iter()
        .zip([args[0], args[1], args[2], 0])
    {
        for i in 0..size {
            memory.insert(base + u64::from(offset(i)), (bits >> (i * 8)) as u8);
        }
        memory.insert(base + u64::from(size), 0xcc);
    }
    super::super::wide_split::conversion_tests::execute(f, &mut memory, &[160, 176, 192, 208]);
    for base in [160, 176, 192, 208] {
        assert_eq!(memory[&(base + u64::from(size))], 0xcc);
    }
    (0..size).fold(0, |bits, i| {
        bits | (u64::from(memory[&(208 + u64::from(offset(i)))]) << (i * 8))
    })
}

#[test]
fn exact_sum_matches_all_computing_widths_and_byte_orders() {
    let machine = crate::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    for fmt in [
        FloatFmt::new(2, 5),
        FloatFmt::new(3, 4),
        FloatFmt::new(3, 5),
        FloatFmt::F16,
        FloatFmt::BF16,
        FloatFmt::F32,
        FloatFmt::F64,
    ] {
        let m = u32::from(fmt.mant_bits);
        let sign = 1u64 << (fmt.total_bits() - 1);
        let one = ((1u64 << (fmt.exp_bits - 1)) - 1) << m;
        let half = if fmt.exp_bits == 2 {
            1 << (m - 1)
        } else {
            one - (1 << m)
        };
        let max = (((1u64 << fmt.exp_bits) - 1) << m) - 1;
        let mut cases = vec![
            [0, 0, 0],
            [sign, one, sign],
            [one, one, one | sign],
            [one + 1, one - 2, one | sign],
            [one + 1, one + 1, (one + 2) | sign],
            [max, one + (1 << m), max | sign],
            [1, half, 1],
            [1, one, 1 | sign],
            [max, max, max | sign],
        ];
        let mut state = 0xb25d_68c1_87a2_39e4u64;
        for _ in 0..32 {
            cases.push(std::array::from_fn(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                state & (sign | (sign - 1))
            }));
        }
        for word in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                let mut f = build(word, endian, fmt);
                let mut ctx =
                    LegalizeCtx::new(&machine, &registry, "win64".into(), Default::default());
                FloatFmaPass.run(&mut f, &mut ctx).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                assert_eq!(FloatFmaPass.run(&mut f, &mut ctx).unwrap().total(), 0);
                super::super::wide_split::split(&mut f, word).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                for &args in &cases {
                    let actual = execute(&f, fmt, args);
                    let (wanted, nan) = expected(args, fmt);
                    if nan {
                        assert!(actual & !sign > max + 1);
                    } else {
                        assert_eq!(actual, wanted, "{word}/{endian:?}/{fmt:?}/{args:x?}");
                    }
                }
            }
        }
    }
}

#[test]
fn malformed_formats_and_carrier_limits_have_distinct_errors() {
    let machine = crate::x86::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    let mut ctx = LegalizeCtx::new(&machine, &registry, "win64".into(), Default::default());
    for fmt in [
        FloatFmt::new(1, 4),
        FloatFmt::new(3, 0),
        FloatFmt::new(u8::MAX, u16::MAX),
    ] {
        let mut f = build(64, Endianness::Little, fmt);
        assert!(matches!(
            FloatFmaPass.run(&mut f, &mut ctx),
            Err(IrError::Semantic(_))
        ));
    }
    let mut f = build(64, Endianness::Little, FloatFmt::new(15, 4096));
    let error = FloatFmaPass.run(&mut f, &mut ctx).unwrap_err();
    assert!(matches!(error, IrError::Unsupported(_)));
}
