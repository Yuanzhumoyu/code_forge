//! S3 内核:loop —— 内层循环内核,主项是生成代码的运行时性能(O2 下核心
//! 耗时 ~10ms 档,满足 31 样本计时;O0 下按比例变慢,如实记录)。
//!
//! 协议同 simple_add.rs(stdout=checksum / stderr=time_ns);全部 u64 环绕
//! 运算,与 loop.c 逐位一致,checksum 可跨后端/跨语言对拍。`core` 经不透明
//! 函数指针调用(`black_box`):阻止跨过程分析把函数克隆/内联进循环,三家
//! 后端看到的是同一个真实调用。

const OUTER: u64 = 5_000;
const INNER: u64 = 1_024;

#[inline(never)]
fn core(mut acc: u64, x: u64) -> u64 {
    let mut i: u64 = 0;
    while i < INNER {
        acc = acc.wrapping_add(i ^ x);
        acc = acc.wrapping_mul(3) | 1;
        i += 1;
    }
    acc
}

fn main() {
    let x: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(42);
    // 经不透明函数指针调用,与 loop.c 的 volatile 函数指针等价。
    let core_fn = std::hint::black_box(core as fn(u64, u64) -> u64);
    let mut acc: u64 = 0;
    let start = std::time::Instant::now();
    for _ in 0..OUTER {
        acc = core_fn(acc, x);
    }
    let elapsed = start.elapsed();
    println!("checksum={acc}");
    eprintln!("time_ns={}", elapsed.as_nanos());
}
