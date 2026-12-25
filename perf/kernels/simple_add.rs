//! S3 内核:simple_add —— 单调用小函数,主项是编译时间而非运行时。
//!
//! 协议(三份 Rust 内核一致,`perf/families.py` 依赖它):
//! * stdout 打印确定性 `checksum=<u64>` —— 纯 u64 环绕运算,与 `.c` 等价内核
//!   逐位一致,可用于跨后端/跨语言输出对拍(`stdout_sha256`);
//! * stderr 打印自计时 `time_ns=<u64>` —— 只测核心循环,排除进程启动噪声;
//! * 输入经 `args()` 读取,对优化器不透明,防止整循环被常量折叠;
//! * `core` 经不透明函数指针调用(`black_box`):阻止跨过程分析把小函数克隆/
//!   内联进循环,三家后端看到的是同一个真实调用。

const ITERS: u64 = 1_000_000;

#[inline(never)]
fn core(acc: u64, x: u64) -> u64 {
    acc.wrapping_add(x)
}

fn main() {
    let x: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(42);
    // 经不透明函数指针调用,与 simple_add.c 的 volatile 函数指针等价。
    let core_fn = std::hint::black_box(core as fn(u64, u64) -> u64);
    let mut acc: u64 = 0;
    let start = std::time::Instant::now();
    for _ in 0..ITERS {
        acc = core_fn(acc, x);
    }
    let elapsed = start.elapsed();
    println!("checksum={acc}");
    eprintln!("time_ns={}", elapsed.as_nanos());
}
