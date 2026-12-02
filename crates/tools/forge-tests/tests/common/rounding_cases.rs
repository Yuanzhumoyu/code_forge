use super::float_harness::{Case, Group};
use code_forge::ir::{Opcode, TypeId};

pub fn cases() -> Vec<Group> {
    let mut groups = Vec::new();
    // 使用独立宿主浮点运算产生期望值，不复制后端的整数合法化算法。
    // 相邻位模式跨过半整数、有效精度及固定宽度整数转换的边界。
    macro_rules! precision {
        ($f:ident, $u:ty, $ty:expr, $sign:expr, $qnan:expr, $snan:expr) => {{
            let mut values: Vec<$u> = vec![
                0,
                1,
                <$f>::MIN_POSITIVE.to_bits(),
                <$f>::MAX.to_bits(),
                <$f>::INFINITY.to_bits(),
                $qnan,
                $snan,
            ];
            for value in [
                0.5 as $f,
                1.0,
                1.5,
                2.5,
                3.5,
                (2.0 as $f).powi(<$f>::MANTISSA_DIGITS as i32 - 1),
                (2.0 as $f).powi(63),
            ] {
                values.extend([value.to_bits() - 1, value.to_bits(), value.to_bits() + 1]);
            }
            values.sort_unstable();
            values.dedup();
            for op in [
                Opcode::Ffloor,
                Opcode::Fceil,
                Opcode::Ftrunc,
                Opcode::Fround,
            ] {
                let mut inputs = Vec::new();
                for bits in values.iter().flat_map(|&x| [x, x | $sign]) {
                    let a = <$f>::from_bits(bits);
                    let expected = match op {
                        Opcode::Ffloor => a.floor(),
                        Opcode::Fceil => a.ceil(),
                        Opcode::Ftrunc => a.trunc(),
                        Opcode::Fround => a.round_ties_even(),
                        _ => unreachable!(),
                    };
                    inputs.push(Case {
                        args: [u64::from(bits), 0],
                        expected: u64::from(expected.to_bits()),
                        nan: expected.is_nan(),
                    });
                }
                groups.push((op, $ty, $ty, inputs));
            }
        }};
    }
    precision!(f32, u32, TypeId::F32, 0x8000_0000, 0x7fc1_2345, 0x7f81_2345);
    precision!(
        f64,
        u64,
        TypeId::F64,
        0x8000_0000_0000_0000,
        0x7ff8_1234_5678_9abc,
        0x7ff0_1234_5678_9abc
    );
    groups
}
