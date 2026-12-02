//! GNU objdump 独立消费实际对象文件；仅解析验收所需的 DIE 层级与属性。
use std::collections::HashMap;

struct Die {
    offset: u64,
    parent: Option<usize>,
    tag: String,
    attributes: HashMap<String, String>,
}

fn parse(text: &str) -> Vec<Die> {
    let mut dies: Vec<Die> = Vec::new();
    let mut ancestors = Vec::new();
    let mut current = None;
    for line in text.lines().map(str::trim) {
        if let Some((header, description)) = line.split_once(">: Abbrev Number: ") {
            current = None;
            let (depth, offset) = header.strip_prefix('<').unwrap().split_once("><").unwrap();
            let depth: usize = depth.parse().unwrap();
            ancestors.truncate(depth);
            let Some(tag) = description
                .split_once('(')
                .map(|(_, tag)| tag.trim_end_matches(')'))
            else {
                continue;
            };
            let parent = depth.checked_sub(1).map(|depth| ancestors[depth]);
            current = Some(dies.len());
            ancestors.push(dies.len());
            dies.push(Die {
                offset: u64::from_str_radix(offset, 16).unwrap(),
                parent,
                tag: tag.into(),
                attributes: HashMap::new(),
            });
        } else if let Some(index) = current
            && let Some((_, attribute)) = line.split_once('>')
            && let Some((name, value)) = attribute.trim().split_once(':')
        {
            assert!(
                dies[index]
                    .attributes
                    .insert(name.trim().into(), value.trim().into())
                    .is_none()
            );
        }
    }
    assert!(!dies.is_empty(), "objdump did not describe any DIEs");
    dies
}

fn text<'a>(die: &'a Die, name: &str) -> &'a str {
    die.attributes
        .get(name)
        .and_then(|value| value.strip_prefix("(string) "))
        .unwrap_or_else(|| panic!("DIE {:#x} ({}) 缺少字符串属性 {name}", die.offset, die.tag))
}

fn reference(die: &Die, name: &str) -> u64 {
    let offset = die.attributes[name]
        .split_once("<0x")
        .unwrap()
        .1
        .split_once('>')
        .unwrap()
        .0;
    u64::from_str_radix(offset, 16).unwrap()
}

fn parameters(dies: &[Die], function: usize) -> Vec<&Die> {
    dies.iter()
        .filter(|die| die.parent == Some(function) && die.tag == "DW_TAG_formal_parameter")
        .collect()
}

fn referenced_type<'a>(dies: &'a [Die], die: &Die) -> &'a Die {
    let target = reference(die, "DW_AT_type");
    dies.iter().find(|die| die.offset == target).unwrap()
}

pub(super) fn verify(text_dump: &str, optimized: bool) {
    let dies = parse(text_dump);
    let functions: Vec<_> = dies
        .iter()
        .enumerate()
        .filter(|(_, die)| die.tag == "DW_TAG_subprogram")
        .collect();
    let named: Vec<_> = functions
        .iter()
        .filter(|(_, die)| text(die, "DW_AT_name") == "source_signature")
        .collect();
    assert_eq!(named.len(), 1);
    let (index, function) = *named[0];
    assert_eq!(text(referenced_type(&dies, function), "DW_AT_name"), "u64");
    let inputs = parameters(&dies, index);
    assert_eq!(inputs.len(), 3);
    assert_eq!(
        inputs
            .iter()
            .map(|die| text(referenced_type(&dies, die), "DW_AT_name"))
            .collect::<Vec<_>>(),
        ["u32", "i16", "u8"]
    );
    assert_eq!(text(inputs[0], "DW_AT_name"), "input");
    assert!(
        inputs[1..]
            .iter()
            .all(|die| !die.attributes.contains_key("DW_AT_name")
                && !die.attributes.contains_key("DW_AT_location"))
    );
    let generic: Vec<_> = functions
        .iter()
        .filter(|(_, die)| text(die, "DW_AT_name").contains("generic_echo"))
        .collect();
    assert_eq!(generic.len(), 2);
    let mut types = Vec::new();
    for (index, function) in generic {
        let inputs = parameters(&dies, *index);
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            reference(function, "DW_AT_type"),
            reference(inputs[0], "DW_AT_type")
        );
        types.push(text(referenced_type(&dies, function), "DW_AT_name"));
        assert_eq!(function.attributes.contains_key("DW_AT_inline"), optimized);
    }
    types.sort();
    assert_eq!(types, ["u32", "u64"]);
    let tuple: Vec<_> = functions
        .iter()
        .filter(|(_, die)| text(die, "DW_AT_name").contains("tuple_sum"))
        .collect();
    assert_eq!(tuple.len(), 1);
    let (index, function) = *tuple[0];
    let inputs = parameters(&dies, index);
    assert_eq!(
        inputs.len(),
        1,
        "tuple fields were incorrectly emitted as separate source parameters"
    );
    assert_eq!(
        text(referenced_type(&dies, inputs[0]), "DW_AT_name"),
        "(u16, u32)"
    );
    assert_eq!(text(referenced_type(&dies, function), "DW_AT_name"), "u64");
    verify_callables(&dies, &functions);
    verify_enum_layouts(&dies);
    if optimized {
        let mut checked = 0;
        for (index, call) in dies
            .iter()
            .enumerate()
            .filter(|(_, die)| die.tag == "DW_TAG_inlined_subroutine")
        {
            let origin = reference(call, "DW_AT_abstract_origin");
            let (origin_index, origin) = dies
                .iter()
                .enumerate()
                .find(|(_, die)| die.offset == origin)
                .unwrap();
            let declared = parameters(&dies, origin_index);
            let instances = parameters(&dies, index);
            assert_eq!(instances.len(), declared.len());
            for (instance, parameter) in instances.iter().zip(declared) {
                assert_eq!(
                    reference(instance, "DW_AT_abstract_origin"),
                    parameter.offset
                );
            }
            checked += usize::from(
                text(origin, "DW_AT_name").contains("generic_echo")
                    || text(origin, "DW_AT_name").contains("tuple_sum"),
            );
        }
        assert_eq!(checked, 3);
    }
}

fn verify_enum_layouts(dies: &[Die]) {
    for (name, expected) in [("TupleEnum", 1), ("DirectEnum", 3), ("NicheEnum", 2)] {
        let enumerations: Vec<_> = dies
            .iter()
            .enumerate()
            .filter(|(_, die)| {
                die.tag == "DW_TAG_structure_type"
                    && die.attributes.get("DW_AT_name").is_some_and(|value| {
                        value.strip_prefix("(string) ").is_some_and(|value| {
                            value == name || value.starts_with(&format!("{name}<"))
                        })
                    })
            })
            .collect();
        assert_eq!(enumerations.len(), 1, "{name}");
        let (index, enumeration) = enumerations[0];
        let parts: Vec<_> = dies
            .iter()
            .enumerate()
            .filter(|(_, die)| die.parent == Some(index) && die.tag == "DW_TAG_variant_part")
            .collect();
        assert_eq!(parts.len(), 1);
        let (part_index, part) = parts[0];
        if name == "TupleEnum" {
            assert!(!part.attributes.contains_key("DW_AT_discr"));
        } else {
            let discriminant = reference(part, "DW_AT_discr");
            let discriminant = dies.iter().find(|die| die.offset == discriminant).unwrap();
            assert_eq!(discriminant.tag, "DW_TAG_member");
            assert_eq!(discriminant.parent, Some(part_index));
            assert!(discriminant.attributes.contains_key("DW_AT_artificial"));
        }
        let variants: Vec<_> = dies
            .iter()
            .enumerate()
            .filter(|(_, die)| die.parent == Some(part_index) && die.tag == "DW_TAG_variant")
            .collect();
        assert_eq!(variants.len(), expected);
        for (variant_index, variant) in variants {
            // 一个变体只发布一个载荷成员；不能把源码字段当成多个独立变体。
            let members: Vec<_> = dies
                .iter()
                .filter(|die| die.parent == Some(variant_index))
                .collect();
            assert_eq!(members.len(), 1);
            let member = members[0];
            assert_eq!(member.tag, "DW_TAG_member");
            assert_eq!(member.attributes["DW_AT_data_member_location"], "(udata) 0");
            let payload = referenced_type(dies, member);
            assert_eq!(payload.tag, "DW_TAG_structure_type");
            assert_eq!(payload.parent, Some(index));
            assert_eq!(text(payload, "DW_AT_name"), text(member, "DW_AT_name"));
            for property in ["DW_AT_byte_size", "DW_AT_alignment"] {
                assert_eq!(
                    payload.attributes[property],
                    enumeration.attributes[property]
                );
            }
            let expected_tag = match (name, text(member, "DW_AT_name")) {
                ("TupleEnum", "Only") | ("NicheEnum", "Full") => None,
                ("DirectEnum", "Empty") => Some("(sdata) -1"),
                ("DirectEnum", "Pair") => Some("(sdata) 7"),
                ("DirectEnum", "Named") => Some("(sdata) 11"),
                ("NicheEnum", "Empty") => Some("(udata) 0"),
                _ => panic!("意外的变体：{name} {}", text(member, "DW_AT_name")),
            };
            assert_eq!(
                variant
                    .attributes
                    .get("DW_AT_discr_value")
                    .map(String::as_str),
                expected_tag
            );
        }
    }
}

fn verify_callables(dies: &[Die], functions: &[(usize, &Die)]) {
    let mut closures = 0;
    let mut adapters = 0;
    let mut explicit = 0;
    for &(index, function) in functions {
        let inputs = parameters(dies, index);
        let Some(first) = inputs.first() else {
            continue;
        };
        let first = referenced_type(dies, first);
        // 函数指针指向合法的匿名 subroutine DIE；只有结构类型才可能是闭包环境。
        let (environment, indirect) = match first.tag.as_str() {
            "DW_TAG_pointer_type" => (referenced_type(dies, first), true),
            "DW_TAG_structure_type" => (first, false),
            _ => continue,
        };
        if environment.tag != "DW_TAG_structure_type" {
            continue;
        }
        let first_name = text(environment, "DW_AT_name");
        if indirect && first_name.starts_with("Closure(") {
            // 闭包源码体保留环境与两个源码参数；环境声明没有伪造存储或名称。
            assert_eq!(inputs.len(), 3);
            assert!(!inputs[0].attributes.contains_key("DW_AT_name"));
            assert!(!inputs[0].attributes.contains_key("DW_AT_location"));
            assert_eq!(text(referenced_type(dies, inputs[1]), "DW_AT_name"), "u16");
            assert_eq!(text(referenced_type(dies, inputs[2]), "DW_AT_name"), "u32");
            assert_eq!(text(inputs[1], "DW_AT_name"), "left");
            assert_eq!(text(inputs[2], "DW_AT_name"), "right");
            closures += 1;
        } else if !indirect && (first_name == "Callable" || first_name.starts_with("Closure(")) {
            if !text(function, "DW_AT_name").contains("call_once") {
                continue;
            }
            // rust-call 的参数展开只属于机器 ABI，调试签名仍有一个完整元组。
            assert_eq!(inputs.len(), 2);
            let tuple = referenced_type(dies, inputs[1]);
            assert_eq!(text(tuple, "DW_AT_name"), "(u16, u32)");
            let tuple_index = dies
                .iter()
                .position(|die| die.offset == tuple.offset)
                .unwrap();
            let fields: Vec<_> = dies
                .iter()
                .filter(|die| die.parent == Some(tuple_index) && die.tag == "DW_TAG_member")
                .collect();
            assert_eq!(fields.len(), 2);
            assert_eq!(text(fields[0], "DW_AT_name"), "__0");
            assert_eq!(text(fields[1], "DW_AT_name"), "__1");
            assert_eq!(text(referenced_type(dies, fields[0]), "DW_AT_name"), "u16");
            assert_eq!(text(referenced_type(dies, fields[1]), "DW_AT_name"), "u32");
            if first_name == "Callable" {
                assert_eq!(text(inputs[0], "DW_AT_name"), "self");
                assert_eq!(text(inputs[1], "DW_AT_name"), "args");
                explicit += 1;
            } else {
                assert!(
                    inputs
                        .iter()
                        .all(|input| !input.attributes.contains_key("DW_AT_location"))
                );
                adapters += 1;
            }
        } else {
            continue;
        }
        assert_eq!(text(referenced_type(dies, function), "DW_AT_name"), "u64");
    }
    assert_eq!((closures, adapters, explicit), (2, 2, 1));
}
