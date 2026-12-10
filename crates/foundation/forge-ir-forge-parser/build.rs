//! lalrpop 生成 forge-text 语法。单改文法必须触发重生成。
fn main() {
    println!("cargo:rerun-if-changed=src/grammar.lalrpop");
    lalrpop::process_root().unwrap();
}
