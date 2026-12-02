//! 真实常量图与不可居住泛型路径由独立 LLVM 调用者在 O0/O2 验收。
use object_file::{Object, ObjectSymbol};
#[path = "common/native_fixture.rs"]
mod native_fixture;

#[test]
fn type_id_and_infallible_paths_match_llvm_at_o0_and_o2() {
    for opt in [0, 2] {
        let (directory, output) = native_fixture::execute(
            "constant-bottom",
            "constant_bottom.rs",
            "constant_bottom_driver.rs",
            opt,
        );
        assert_eq!(
            output.trim(),
            "constant_bottom_checks=14 all_constant_bottom_controls_ok=true"
        );
        let bytes = std::fs::read(directory.join("values.o")).unwrap();
        let object = object_file::File::parse(bytes.as_slice()).unwrap();
        // 强制导出的不可居住函数确实进入生产对象，不能因未单态化而假通过。
        for name in [
            "empty_discriminant",
            "single_bottom_discriminant",
            "TYPE_IDS",
            "MIXED_TYPE_ID",
        ] {
            assert!(object.symbols().any(|symbol| {
                symbol.is_definition()
                    && symbol
                        .name()
                        .is_ok_and(|actual| actual.trim_start_matches('_') == name)
            }));
        }
        println!("{}", directory.display());
    }
}
