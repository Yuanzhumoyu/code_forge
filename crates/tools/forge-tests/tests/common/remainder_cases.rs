//! 输入在运行时以整数位模式传入，确保关闭优化与 O2 都执行取余指令。
//! 宿主 % 使用独立的 fmod 实现；不能用浮点商乘回相减作为期望值。
use super::float_harness::{Case, Group};
use code_forge::prelude::*;

pub fn cases() -> Vec<Group> {
    [(TypeId::F32, 23, 8), (TypeId::F64, 52, 11)]
        .into_iter()
        .map(|(ty, m, e)| {
            let sign = 1u64 << (m + e);
            let infinity = ((1u64 << e) - 1) << m;
            let one = ((1u64 << (e - 1)) - 1) << m;
            let smallest_normal = 1u64 << m;
            let encode = |x: f64| {
                if ty == TypeId::F32 {
                    u64::from((x as f32).to_bits())
                } else {
                    x.to_bits()
                }
            };
            let mut pairs = vec![
                (0, one),
                (one, 0),
                (one, infinity),
                (infinity, one),
                (infinity, infinity),
                (infinity + 1, one),
                (one, infinity + 1),
                (infinity + (1u64 << (m - 1)), one),
                (one, infinity + (1u64 << (m - 1))),
                (one, one),
                (one - 1, one),
                (one + 1, one),
                (one, one - 1),
                (one, one + 1),
                (1, 3),
                (3, 2),
                (smallest_normal - 1, 3),
                (smallest_normal, 3),
                (smallest_normal + 1, smallest_normal - 1),
                (infinity - 1, 3),
                (infinity - 1, one + 1),
                (one, 3),
                (infinity - 1, smallest_normal + 1),
                (infinity - 1, infinity - 2),
            ];
            for (a, b) in [(5.5, 2.0), (6.0, 3.0), (1.0, 0.1), (10.0, 0.3)] {
                pairs.push((encode(a), encode(b)));
            }
            let mut cases = Vec::new();
            for (a, b) in pairs {
                // 四种符号组合分别检查：余数只跟随被除数，整除必须保留负零。
                for sa in [0, sign] {
                    for sb in [0, sign] {
                        let args = [a | sa, b | sb];
                        let (expected, nan) = if ty == TypeId::F32 {
                            let r = f32::from_bits(args[0] as u32) % f32::from_bits(args[1] as u32);
                            (u64::from(r.to_bits()), r.is_nan())
                        } else {
                            let r = f64::from_bits(args[0]) % f64::from_bits(args[1]);
                            (r.to_bits(), r.is_nan())
                        };
                        cases.push(Case {
                            args,
                            expected,
                            nan,
                        });
                    }
                }
            }
            (Opcode::Frem, ty, ty, cases)
        })
        .collect()
}
