// KD-12：Iterator::count 的闭包经 rust-call 接收 (累计值, String) 元组。
// 期望包含程序名的三个参数；不能用独立 LLVM 观察者替代本复现。
fn main() {
    std::process::exit(std::env::args().count() as i32);
}
