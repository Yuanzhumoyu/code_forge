//! 大对象的值复制、精确末尾与重叠行为由独立 LLVM 调用者验收。
#[path = "common/native_fixture.rs"]
mod native_fixture;

#[test]
fn aggregate_copies_have_bounded_code_and_match_llvm() {
    for opt in [0, 2] {
        let (directory, output) = native_fixture::execute(
            "aggregate-copy",
            "aggregate_copy.rs",
            "aggregate_copy_driver.rs",
            opt,
        );
        assert_eq!(
            output.trim(),
            "aggregate_copy_checks=8 all_copy_controls_ok=true"
        );
        // 夹具没有大型静态数据；此上限拒绝按 128 KiB 对象逐字节展开机器码。
        // 精确字节与源、目的地守卫另外验证，不能通过遗漏实际复制来满足规模约束。
        assert!(std::fs::metadata(directory.join("values.o")).unwrap().len() < 1024 * 1024);
        println!("{}", directory.display());
    }
}
