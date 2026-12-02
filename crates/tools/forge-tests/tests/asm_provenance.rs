//! 出处守卫交付真实资料检查，缺缓存不能凭外层 libtest 成功放行。
#[test]
fn provenance_matches_the_vendored_corpus() {
    forge_test_model::report_test("provenance_matches_the_vendored_corpus", || {
        forge_tests::asm::provenance::verify(&forge_tests::asm::corpus_root())
    });
}
