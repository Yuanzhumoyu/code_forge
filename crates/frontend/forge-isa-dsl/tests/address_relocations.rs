//! 任意定宽谱面的地址基准声明，不借助AArch64名称或本机指针宽度选择。
use forge_isa_dsl::expand_str;
use std::path::Path;

const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/sym_copy.toml");

fn spec(semantic: &str, base: &str) -> String {
    let source = SPEC.replace("[inst.MOVI]", "[inst.MOVI]\nreloc = \"address\"");
    format!(
        "{source}\n[asm.reloc.address]\nsemantics = \"{semantic}\"\noperand = \"u16\"\n{base}\n"
    )
}

#[test]
fn address_page_and_slot_declarations_validate_before_generation() {
    for (semantic, base) in [
        ("got", "pc_relative = false"),
        ("got", "pc_relative = true\npage_bits = 4"),
        ("pc_relative", "page_bits = 12"),
        ("pc_relative", "page_bits = 63"),
    ] {
        expand_str(&spec(semantic, base), "address", Path::new("address.toml")).unwrap();
    }
    for (semantic, base, message) in [
        ("got", "", "declare pc_relative"),
        ("got_relative", "", "unknown variant"),
        ("got", "pc_relative = false\npage_bits = 4", "page_bits"),
        ("absolute", "page_bits = 4", "page_bits"),
        ("pc_relative", "page_bits = 64", "page_bits"),
        (
            "tls_got_thread_offset",
            "pc_relative = true\npage_bits = 4",
            "page_bits",
        ),
    ] {
        let error =
            expand_str(&spec(semantic, base), "address", Path::new("address.toml")).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}
