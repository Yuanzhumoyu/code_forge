//! 标量SHA参考加独立LLVM真实指令参照；运行时输入、非对齐与三种输入别名完整遍历。
#[cfg(target_arch = "x86")]
use std::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

unsafe extern "C" {
    fn sha256_msg1(a: *const u32, b: *const u32, k: *const u32, out: *mut u32);
    fn sha256_msg2(a: *const u32, b: *const u32, k: *const u32, out: *mut u32);
    fn sha256_rounds2(a: *const u32, b: *const u32, k: *const u32, out: *mut u32);
}

fn sigma0(v: u32) -> u32 {
    v.rotate_right(7) ^ v.rotate_right(18) ^ (v >> 3)
}

fn sigma1(v: u32) -> u32 {
    v.rotate_right(17) ^ v.rotate_right(19) ^ (v >> 10)
}

fn scalar(operation: usize, a: [u32; 4], b: [u32; 4], k: [u32; 4]) -> [u32; 4] {
    match operation {
        0 => [
            a[0].wrapping_add(sigma0(a[1])),
            a[1].wrapping_add(sigma0(a[2])),
            a[2].wrapping_add(sigma0(a[3])),
            a[3].wrapping_add(sigma0(b[0])),
        ],
        1 => {
            let w16 = a[0].wrapping_add(sigma1(b[2]));
            let w17 = a[1].wrapping_add(sigma1(b[3]));
            [
                w16,
                w17,
                a[2].wrapping_add(sigma1(w16)),
                a[3].wrapping_add(sigma1(w17)),
            ]
        }
        2 => {
            // 参照SHA标准的A..H状态数组，与指令的低lane在前分组独立表达。
            let mut state = [b[3], b[2], a[3], a[2], b[1], b[0], a[1], a[0]];
            for word in &k[..2] {
                let [a, b, c, d, e, f, g, h] = state;
                let choose = (e & f) ^ (!e & g);
                let majority = (a & b) ^ (a & c) ^ (b & c);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let t1 = [h, choose, s1, *word]
                    .into_iter()
                    .fold(0u32, u32::wrapping_add);
                let t2 = s0.wrapping_add(majority);
                state = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
            }
            [state[5], state[4], state[1], state[0]]
        }
        _ => unreachable!(),
    }
}

#[target_feature(enable = "sha")]
unsafe fn llvm(operation: usize, a: [u32; 4], b: [u32; 4], k: [u32; 4]) -> [u32; 4] {
    unsafe {
        let a = std::mem::transmute::<[u32; 4], __m128i>(a);
        let b = std::mem::transmute::<[u32; 4], __m128i>(b);
        let k = std::mem::transmute::<[u32; 4], __m128i>(k);
        let result = match operation {
            0 => _mm_sha256msg1_epu32(a, b),
            1 => _mm_sha256msg2_epu32(a, b),
            2 => _mm_sha256rnds2_epu32(a, b, k),
            _ => unreachable!(),
        };
        std::mem::transmute::<__m128i, [u32; 4]>(result)
    }
}

fn main() {
    let oracle = is_x86_feature_detected!("sha");
    let mut seed = 0x9e3779b9u32;
    let mut checks = 0;
    for case in 0..512 {
        let inputs: [[u32; 6]; 3] = std::array::from_fn(|group| {
            std::array::from_fn(|lane| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                match case {
                    0 => 0,
                    1 => u32::MAX,
                    2 => 1 << ((group * 6 + lane) % 32),
                    3 => !(1 << ((group * 6 + lane) % 32)),
                    _ => seed,
                }
            })
        });
        for (operation, function) in [
            sha256_msg1 as unsafe extern "C" fn(*const u32, *const u32, *const u32, *mut u32),
            sha256_msg2,
            sha256_rounds2,
        ]
        .into_iter()
        .enumerate()
        {
            let [a, b, k] = inputs.map(|value| value[1..5].try_into().unwrap());
            let expected = scalar(operation, a, b, k);
            if oracle {
                assert_eq!(unsafe { llvm(operation, a, b, k) }, expected);
            }
            for alias in 0..4 {
                let mut values = inputs;
                let mut separate = [0xa5a5a5a5u32; 6];
                let output = if alias < 3 {
                    unsafe { values[alias].as_mut_ptr().add(1) }
                } else {
                    unsafe { separate.as_mut_ptr().add(1) }
                };
                unsafe {
                    function(
                        values[0].as_ptr().add(1),
                        values[1].as_ptr().add(1),
                        values[2].as_ptr().add(1),
                        output,
                    );
                }
                let result = if alias < 3 {
                    &values[alias][1..5]
                } else {
                    &separate[1..5]
                };
                assert_eq!(
                    result, &expected,
                    "case={case} operation={operation} alias={alias}"
                );
                checks += 4;
                for group in 0..3 {
                    assert_eq!(
                        (values[group][0], values[group][5]),
                        (inputs[group][0], inputs[group][5])
                    );
                    if alias != group {
                        assert_eq!(values[group], inputs[group]);
                    }
                }
                assert_eq!((separate[0], separate[5]), (0xa5a5a5a5, 0xa5a5a5a5));
            }
        }
    }
    println!("sha256_checks={checks} llvm_sha_oracle={oracle} all_sha256_controls_ok=true");
}
