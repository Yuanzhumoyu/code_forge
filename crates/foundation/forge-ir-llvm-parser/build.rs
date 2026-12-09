//! lalrpop 生成 LLVM 文本语法。
//!
//! **显式重跑依赖**：本 crate 没有其他 rerun 指令，但 `process_root()` 不负责
//! 发 `rerun-if-changed` ⇒ 单改 `src/grammar.lalrpop` 时可能拿旧生成物。
fn main() {
    println!("cargo:rerun-if-changed=src/grammar.lalrpop");
    lalrpop::process_root().unwrap();
}
