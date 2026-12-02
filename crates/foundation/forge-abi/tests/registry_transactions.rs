//! 插件 ABI 扩展必须全有或全无，不能让后半段错误污染宿主约定。
use forge_abi::builtin;

const RULES: &str = "name = \"plugin_cc\"\nparent = \"c\"\n";
const BINDING: &str = "isa = \"plugin_isa\"\nconv = \"plugin_cc\"\n[pools]\nint = [\"R0\"]\n";

#[test]
fn invalid_binding_does_not_leave_valid_rules() {
    let mut registry = builtin::registry().unwrap();
    let names = registry
        .conv_names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let bindings = registry.binding_names();
    assert!(registry.prepare_extension(RULES, "invalid TOML").is_err());
    assert_eq!(registry.conv_names(), names);
    assert_eq!(registry.binding_names(), bindings);
}

#[test]
fn cancellation_and_commit_have_distinct_effects() {
    let mut registry = builtin::registry().unwrap();
    drop(registry.prepare_extension(RULES, BINDING).unwrap());
    assert!(registry.rules("plugin_cc").is_none());
    assert!(registry.binding("plugin_isa", "plugin_cc").is_none());
    registry
        .prepare_extension(RULES, BINDING)
        .unwrap()
        .publish();
    assert!(registry.rules("plugin_cc").is_some());
    assert!(registry.binding("plugin_isa", "plugin_cc").is_some());
    // 相同数据可以由多个插件共享，但不得改变已有调用的解释。
    registry
        .prepare_extension(RULES, BINDING)
        .unwrap()
        .publish();
    let rules = registry.rules("plugin_cc").unwrap().clone();
    assert!(
        registry
            .prepare_extension("name = \"plugin_cc\"\nparent = \"sysv64\"\n", "")
            .is_err()
    );
    assert_eq!(registry.rules("plugin_cc"), Some(&rules));
    assert!(
        registry
            .prepare_extension(
                "",
                "isa = \"plugin_isa\"\nconv = \"plugin_cc\"\n[pools]\nint = [\"R1\"]\n"
            )
            .is_err()
    );
    assert_eq!(
        registry
            .binding_names()
            .iter()
            .filter(|(isa, _)| isa == "plugin_isa")
            .count(),
        1
    );
}

#[test]
fn ambiguous_alias_is_rejected_before_publication() {
    let mut registry = builtin::registry().unwrap();
    let err = registry
        .prepare_extension(
            "name = \"plugin_c\"\nparent = \"c\"\naliases = [\"c\"]\n",
            "isa = \"x86_64\"\nconv = \"plugin_c\"\n[pools]\nint = [\"RCX\"]\n",
        )
        .err()
        .expect("内置 win64 已经声明了 C 别名");
    assert!(err.to_string().contains("多份候选"));
    assert!(registry.rules("plugin_c").is_none());
    assert!(registry.binding("x86_64", "plugin_c").is_none());
}

#[test]
fn link_encoding_is_explicit_and_integer_fields_cannot_carry_native_attributes() {
    use forge_abi_model::{LinkEncoding, LinkFormat};
    let mut registry = builtin::registry().unwrap();
    for entry in [
        "{ type = 1 }",
        "{ encoding = \"integer\", type = 1 }",
        "{ encoding = \"integer\", clear_mask = 1 }",
        "{ encoding = \"integer\", clear_bits = [] }",
        "{ encoding = \"native\", type = 1, clear_mask = 1 }",
        "{ encoding = \"native\", type = 1 }",
    ] {
        let binding = format!("{BINDING}[link.elf]\naddress = {entry}\n");
        assert!(
            registry.prepare_extension(RULES, &binding).is_err(),
            "{entry}"
        );
        assert!(registry.rules("plugin_cc").is_none());
    }
    for format in [LinkFormat::Elf, LinkFormat::Coff, LinkFormat::MachO] {
        assert_eq!(
            registry
                .link_table("x86_64", format)
                .unwrap()
                .lookup(format, "abs64")
                .unwrap()
                .encoding,
            LinkEncoding::Integer {}
        );
    }
}

#[test]
fn conflicting_link_semantics_are_rejected_before_publication() {
    let mut registry = builtin::registry().unwrap();
    registry
        .prepare_extension(
            RULES,
            "isa = \"plugin_isa\"\nconv = \"plugin_cc\"\n[pools]\n[link.elf.call]\nencoding = \"native\"\ntype = 1\nclear_bits = []\n",
        )
        .unwrap()
        .publish();
    let err = registry
        .prepare_extension(
            "name = \"second_cc\"\nparent = \"c\"\n",
            "isa = \"plugin_isa\"\nconv = \"second_cc\"\n[pools]\n[link.elf.call]\nencoding = \"native\"\ntype = 2\nclear_bits = []\n",
        )
        .err()
        .expect("同 ISA 的 call 重定位定义不能依赖约定");
    assert!(err.to_string().contains("声明冲突"));
    assert!(registry.rules("second_cc").is_none());
    assert!(registry.binding("plugin_isa", "second_cc").is_none());
}

#[test]
fn native_bit_ranges_are_validated_before_registration_and_survive_snapshots() {
    use forge_abi_model::{LinkBitRange, LinkEncoding, LinkFormat};
    let mut registry = builtin::registry().unwrap();
    for ranges in [
        "[{ start = 0, width = 0 }]",
        "[{ start = 4294967295, width = 1 }]",
        "[{ start = 0, width = 9 }, { start = 8, width = 1 }]",
        "[{ start = 128, width = 3 }, { start = 2, width = 1 }]",
        "[{ start = 2, width = 1, unused = 0 }]",
    ] {
        let binding = format!(
            "{BINDING}[link.elf.wide]\nencoding = \"native\"\ntype = 1\nclear_bits = {ranges}\n"
        );
        assert!(
            registry.prepare_extension(RULES, &binding).is_err(),
            "{ranges}"
        );
        assert!(registry.rules("plugin_cc").is_none());
        assert!(registry.binding("plugin_isa", "plugin_cc").is_none());
    }
    let binding = format!(
        "{BINDING}[link.elf.wide]\nencoding = \"native\"\ntype = 1\n\
         clear_bits = [{{ start = 3, width = 7 }}, {{ start = 253, width = 11 }}]\n"
    );
    registry
        .prepare_extension(RULES, &binding)
        .unwrap()
        .publish();
    let binding = registry.binding("plugin_isa", "plugin_cc").unwrap();
    // 同一序列化入口用于 ABI 快照与插件请求；不能只验证内存中构造的 Vec。
    let text = registry.encode_snapshot().unwrap();
    let decoded = forge_abi::AbiRegistry::decode_snapshot(&text).unwrap();
    assert_eq!(decoded.binding("plugin_isa", "plugin_cc"), Some(binding));
    assert_eq!(
        registry
            .link_table("plugin_isa", LinkFormat::Elf)
            .unwrap()
            .lookup(LinkFormat::Elf, "wide")
            .unwrap()
            .encoding,
        LinkEncoding::Native {
            rtype: 1,
            clear_bits: vec![
                LinkBitRange { start: 3, width: 7 },
                LinkBitRange {
                    start: 253,
                    width: 11
                }
            ],
        }
    );
}
