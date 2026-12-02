//! 外部定宽目标可以独立选择 TLS 槽的寻址基准；生成通过不是 TLS 机器执行证据。
use forge_isa_dsl::expand_str;
use std::path::Path;

const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/sym_copy.toml");

fn spec(semantics: &str, base: &str) -> String {
    let source = SPEC.replace("[inst.MOVI]", "[inst.MOVI]\nreloc = \"tls_position\"");
    format!(
        "{source}\n[asm.reloc.tls_position]\nsemantics = \"{semantics}\"\noperand = \"u16\"\n{base}\n"
    )
}

#[test]
fn tls_slot_declarations_require_an_explicit_instruction_address_base() {
    for semantic in [
        "tls_got_thread_offset",
        "tls_got_dynamic_index",
        "tls_got_module_index",
        "tls_got_descriptor",
    ] {
        for base in ["pc_relative = true", "pc_relative = false"] {
            expand_str(
                &spec(semantic, base),
                "tls_fixture",
                Path::new("tls_fixture.toml"),
            )
            .unwrap();
        }
        let error = expand_str(
            &spec(semantic, ""),
            "tls_fixture",
            Path::new("tls_fixture.toml"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("declare pc_relative"), "{error}");
    }
}

#[test]
fn direct_tls_offsets_reject_a_pc_base() {
    for semantic in ["tls_thread_offset", "tls_module_offset"] {
        expand_str(
            &spec(semantic, ""),
            "tls_fixture",
            Path::new("tls_fixture.toml"),
        )
        .unwrap();
        let error = expand_str(
            &spec(semantic, "pc_relative = true"),
            "tls_fixture",
            Path::new("tls_fixture.toml"),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("cannot use a PC base"),
            "{error}"
        );
    }
    let error = expand_str(
        &spec("absolute", "pc_relative = false"),
        "tls_fixture",
        Path::new("tls_fixture.toml"),
    )
    .unwrap_err();
    assert!(error.to_string().contains("already defines"), "{error}");
}

#[test]
fn link_markers_have_symbols_and_no_numeric_fields() {
    let source = include_str!("../../../backend/forge-codegen/tests/isa/tls100.toml");
    expand_str(source, "marker_fixture", Path::new("marker_fixture.toml")).unwrap();
    // 结构错误必须在声明期拒绝，不能生成覆盖寄存器位的假立即数重定位。
    for (from, to, diagnostic) in [
        (
            "encode = \"marker\"",
            "encode = \"marker\"\nbits = 16",
            "no numeric width",
        ),
        (
            "encode = \"marker\"",
            "encode = \"marker\"\nfields = [\"src\"]",
            "no fields",
        ),
        ("require = true", "require = false", "symbol.require"),
        (
            "tls_descriptor_call",
            "tls_module_offset",
            "numeric relocation semantics",
        ),
        ("{symbol:marker}", "{symbol:marker@src}", "no field binding"),
        (
            "reloc = \"descriptor_call\"",
            "",
            "requires its own relocation",
        ),
        (
            "operand = \"marker\"",
            "operand = \"offset\"",
            "has no numeric bit field",
        ),
        (
            "operand = \"marker\"",
            "operand = \"marker\"\nvia = \"fake\"",
            "cannot transform",
        ),
    ] {
        let error = expand_str(
            &source.replace(from, to),
            "marker_fixture",
            Path::new("marker_fixture.toml"),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains(diagnostic),
            "{diagnostic}: {error}"
        );
    }
}

#[test]
fn reports_distinguish_link_metadata_from_register_fields() {
    let source = include_str!("../../../backend/forge-codegen/tests/isa/tls100.toml");
    let (_, rows) = forge_isa_dsl::report::insts(source).unwrap();
    let call = rows
        .iter()
        .find(|row| row.name == "DESCRIPTOR_CALL")
        .unwrap();
    assert!(call.ops[0].contains("链接标记（无编码字段）"));
    assert!(call.ops[1].contains("字段 src（同名）"), "{:?}", call.ops);
}
