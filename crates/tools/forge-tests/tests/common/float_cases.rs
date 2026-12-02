use code_forge::ir::{Opcode, TypeId};

use super::float_harness::{Case, Group};

// Separate host operations supply arithmetic expectations. Sign changes use
// literal IEEE masks so signaling NaNs never pass through host arithmetic.
macro_rules! precision {
    ($groups:ident, $f:ident, $u:ty, $ty:expr, $sign:expr, $qnan:expr, $snan:expr) => {{
        let values: &[$u] = &[
            0,
            $sign,
            1,
            $sign | 1,
            <$f>::MIN_POSITIVE.to_bits(),
            <$f>::MAX.to_bits(),
            <$f>::INFINITY.to_bits(),
            <$f>::NEG_INFINITY.to_bits(),
            (1.5 as $f).to_bits(),
            (-2.25 as $f).to_bits(),
            $qnan,
            $snan,
            $sign | $qnan,
            $sign | $snan,
        ];
        for op in [Opcode::Fneg, Opcode::Fabs, Opcode::Fcopysign, Opcode::Fsqrt] {
            let mut inputs = Vec::new();
            for &bits in values {
                let a = <$f>::from_bits(bits);
                for sign in if op == Opcode::Fcopysign {
                    &[0, $sign][..]
                } else {
                    &[0][..]
                } {
                    let expected = match op {
                        Opcode::Fneg => bits ^ $sign,
                        Opcode::Fabs => bits & !$sign,
                        Opcode::Fcopysign => (bits & !$sign) | sign,
                        Opcode::Fsqrt => a.sqrt().to_bits(),
                        _ => unreachable!(),
                    };
                    inputs.push(Case {
                        args: [u64::from(bits), u64::from(*sign)],
                        expected: u64::from(expected),
                        nan: op == Opcode::Fsqrt && a.sqrt().is_nan(),
                    });
                }
            }
            $groups.push((op, $ty, $ty, inputs));
        }
        // Both argument orders, both zero signs, quiet/signaling NaNs, infinities,
        // and the subnormal boundary distinguish hardware min/max contracts.
        let pairs = [
            (0, $sign),
            ($qnan, (3.0 as $f).to_bits()),
            ($snan, (-3.0 as $f).to_bits()),
            ($qnan, $sign | $snan),
            (<$f>::NEG_INFINITY.to_bits(), <$f>::INFINITY.to_bits()),
            (1, <$f>::MIN_POSITIVE.to_bits()),
            (($sign | 1), $sign | <$f>::MIN_POSITIVE.to_bits()),
            ((-1.5 as $f).to_bits(), (2.25 as $f).to_bits()),
        ];
        for op in [Opcode::Fmin, Opcode::Fmax] {
            let mut inputs = Vec::new();
            for (a, b) in pairs.into_iter().flat_map(|(a, b)| [(a, b), (b, a)]) {
                let x = <$f>::from_bits(a);
                let y = <$f>::from_bits(b);
                let expected = if a & !$sign == 0 && b & !$sign == 0 {
                    if op == Opcode::Fmin { a | b } else { a & b }
                } else if x.is_nan() {
                    b
                } else if y.is_nan() {
                    a
                } else if op == Opcode::Fmin {
                    x.min(y).to_bits()
                } else {
                    x.max(y).to_bits()
                };
                inputs.push(Case {
                    args: [u64::from(a), u64::from(b)],
                    expected: u64::from(expected),
                    nan: x.is_nan() && y.is_nan(),
                });
            }
            $groups.push((op, $ty, $ty, inputs));
        }
    }};
}

pub fn cases() -> Vec<Group> {
    let mut groups = Vec::new();
    precision!(
        groups,
        f32,
        u32,
        TypeId::F32,
        0x8000_0000u32,
        0x7fc1_2345,
        0x7f81_2345
    );
    precision!(
        groups,
        f64,
        u64,
        TypeId::F64,
        0x8000_0000_0000_0000u64,
        0x7ff8_1234_5678_9abc,
        0x7ff0_1234_5678_9abc
    );
    let mut extension = Vec::new();
    for bits in [
        0,
        0x8000_0000,
        1,
        0x007f_ffff,
        0x0080_0000,
        0x7f7f_ffff,
        0xff7f_ffff,
        0x7f80_0000,
        0xff80_0000,
        0x7fc1_2345,
        0x7f81_2345,
    ] {
        let value = f32::from_bits(bits) as f64;
        extension.push(Case {
            args: [u64::from(bits), 0],
            expected: value.to_bits(),
            nan: value.is_nan(),
        });
    }
    groups.push((Opcode::Fpext, TypeId::F32, TypeId::F64, extension));
    let mut truncation = Vec::new();
    for value in [
        0.0,
        -0.0,
        f64::from(f32::from_bits(1)),
        2f64.powi(-150),
        -2f64.powi(-150),
        3.0 * 2f64.powi(-150),
        f64::from(f32::MIN_POSITIVE),
        1.0 + 2f64.powi(-24),
        1.0 + 3.0 * 2f64.powi(-24),
        f64::from(f32::MAX),
        f64::MAX,
        -f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_1234_5678_9abc),
        f64::from_bits(0x7ff0_1234_5678_9abc),
    ] {
        truncation.push(Case {
            args: [value.to_bits(), 0],
            expected: u64::from((value as f32).to_bits()),
            nan: value.is_nan(),
        });
    }
    groups.push((Opcode::Fptrunc, TypeId::F64, TypeId::F32, truncation));
    groups
}
