use super::super::collection::{
    Carrier, Layout, Primitive, Representation, ScalarKind, Shape, TypeCollection, TypeId, TypeNode,
};
use super::super::instances::{
    FunctionDebug, FunctionSources, SourceDescription, SourceValue, SourceVariable, StorageView,
};
use super::super::scopes::{InlineCall, InlineFunction, Scope, ScopeTree};
use super::super::test_decode::{Die, Value, decode};
use super::super::types::ByteOrder;
use super::super::{DwarfAddressSpaces, DwarfTarget, FnLines, build_dwarf_sections};
use super::*;
use code_forge::forge_object::{DebugSection, DebugTarget};
use code_forge::ir::Endianness;

fn declaration(line: u32) -> Declaration {
    Declaration {
        file: Some("scopes.rs".into()),
        line: Some(line),
        column: Some(3),
    }
}
fn lexical(parent: usize) -> Scope {
    Scope {
        parent: Some(parent),
        declaration: declaration(11),
        inlined: None,
    }
}
fn inline(parent: usize, function: usize) -> Scope {
    Scope {
        inlined: Some(InlineCall {
            function,
            callsite: declaration(17),
        }),
        ..lexical(parent)
    }
}
fn source(name: &str, scope: usize, argument_index: Option<u16>) -> SourceVariable {
    SourceVariable {
        name: name.into(),
        scope,
        argument_index,
        declaration: declaration(19),
        description: SourceDescription::Whole(SourceValue::Constant {
            root: 0,
            value: super::super::values::ConstantValue::Immediate {
                bytes: vec![7, 0, 0, 0],
                addresses: Vec::new(),
            },
        }),
    }
}
fn function() -> FunctionDebug {
    let scopes = ScopeTree::new(
        vec![
            Scope::root(),
            inline(0, 0),
            lexical(1),
            inline(2, 1),
            lexical(0),
            inline(0, 0),
        ],
        ["first", "second"]
            .map(|symbol| InlineFunction {
                symbol: symbol.into(),
                name: "same name".into(),
                declaration: declaration(7),
                signature: crate::dwarf::collection::FunctionSignature {
                    output: Some(TypeId(0)),
                    inputs: vec![TypeId(0)],
                    variadic: false,
                },
            })
            .into(),
    )
    .unwrap();
    FunctionDebug::new(
        "physical".into(),
        TypeCollection {
            roots: vec![TypeId(0)],
            nodes: vec![TypeNode {
                name: "u32".into(),
                shape: Shape::Scalar(ScalarKind::Unsigned),
                layout: Layout {
                    bytes: 4,
                    align: 1,
                    sized: true,
                    representation: Representation::Scalar(Carrier {
                        primitive: Primitive::Integer { signed: false },
                        bytes: 4,
                    }),
                },
            }],
        },
        vec![StorageView::Unavailable],
        crate::dwarf::collection::FunctionSignature {
            output: Some(TypeId(0)),
            inputs: vec![TypeId(0)],
            variadic: false,
        },
    )
    .unwrap()
    .publish_sources(FunctionSources {
        storage_space: 0,
        scopes,
        variables: vec![
            source("physical_arg", 0, Some(1)),
            source("self", 1, Some(1)),
            source("shadow", 2, None),
            source("leaf_arg", 3, Some(1)),
            source("shadow", 4, None),
            source("dead", 5, None),
        ],
        contracts: Vec::new(),
    })
    .unwrap()
}
fn rows() -> Vec<(u32, SourceLocation)> {
    [
        (0, Some(0)),
        (3, Some(2)),
        (7, Some(3)),
        (13, None),
        (19, Some(1)),
        (23, Some(4)),
        (31, Some(0)),
    ]
    .map(|(offset, scope)| {
        (
            offset,
            SourceLocation {
                scope,
                ..SourceLocation::new("scopes.rs", 23, 5)
            },
        )
    })
    .into()
}
fn sections(
    target: DwarfTarget,
    function: &FunctionDebug,
    rows: Vec<(u32, SourceLocation)>,
) -> Result<Vec<DebugSection>, String> {
    let lines: Vec<FnLines> = vec![(
        "physical".into(),
        SourceLocation::new("scopes.rs", 3, 1),
        rows,
    )];
    build_dwarf_sections(DebugUnitInput {
        target,
        spaces: &DwarfAddressSpaces {
            default: 0,
            classes: HashMap::new(),
        },
        lines: &lines,
        functions: std::slice::from_ref(function),
        frame_registers: &HashMap::new(),
        producer: "forge",
        source: "scopes.rs",
        code_span: 37,
        function_sizes: &HashMap::from([("physical".into(), 37)]),
        full: true,
    })
}
fn parent<'a>(dies: &'a [Die], die: &Die) -> &'a Die {
    let index = dies
        .iter()
        .position(|item| item.offset == die.offset)
        .unwrap();
    dies[..index]
        .iter()
        .rev()
        .find(|item| item.depth + 1 == die.depth)
        .unwrap()
}

#[test]
fn nested_inline_and_shadowed_sources_have_exact_parents_and_relocated_disjoint_ranges() {
    for bits in (8..=64).step_by(8) {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget::new(bits, endian).unwrap();
            let sections = sections(target, &function(), rows()).unwrap();
            let find = |name: &str| {
                sections
                    .iter()
                    .find(|section| section.name == name)
                    .unwrap()
            };
            let order = if endian == Endianness::Little {
                ByteOrder::Little
            } else {
                ByteOrder::Big
            };
            let dies = decode(
                &find(".debug_info").data,
                &find(".debug_abbrev").data,
                order,
            );
            let physical = dies
                .iter()
                .find(|die| die.attributes.get(&0x03) == Some(&Value::Text("physical".into())))
                .unwrap();
            let argument = dies
                .iter()
                .find(|die| die.attributes.get(&0x03) == Some(&Value::Text("physical_arg".into())))
                .unwrap();
            assert_eq!(parent(&dies, argument).offset, physical.offset);
            let self_argument = dies
                .iter()
                .find(|die| die.attributes.get(&0x03) == Some(&Value::Text("self".into())))
                .unwrap();
            let first_call = parent(&dies, self_argument);
            assert_eq!(first_call.tag, 0x1d);
            assert_eq!(parent(&dies, first_call).offset, physical.offset);
            let Some(Value::Reference(first_origin)) = first_call.attributes.get(&0x31) else {
                panic!("missing inline origin");
            };
            let origin = dies.iter().find(|die| die.offset == *first_origin).unwrap();
            assert_eq!(origin.tag, 0x2e);
            assert_eq!(
                origin.attributes.get(&0x6e),
                Some(&Value::Text("first".into()))
            );
            let leaf = dies
                .iter()
                .find(|die| die.attributes.get(&0x03) == Some(&Value::Text("leaf_arg".into())))
                .unwrap();
            let second_call = parent(&dies, leaf);
            assert_eq!(second_call.tag, 0x1d);
            assert_eq!(parent(&dies, second_call).tag, 0x0b);
            assert_eq!(
                parent(&dies, parent(&dies, second_call)).offset,
                first_call.offset
            );
            let Some(Value::Reference(second_origin)) = second_call.attributes.get(&0x31) else {
                panic!("missing nested inline origin");
            };
            assert_ne!(first_origin, second_origin);
            let shadows: Vec<_> = dies
                .iter()
                .filter(|die| die.attributes.get(&0x03) == Some(&Value::Text("shadow".into())))
                .collect();
            assert_eq!(shadows.len(), 2);
            assert_ne!(
                parent(&dies, shadows[0]).offset,
                parent(&dies, shadows[1]).offset
            );
            let dead = dies
                .iter()
                .find(|die| die.attributes.get(&0x03) == Some(&Value::Text("dead".into())))
                .unwrap();
            assert!(!dead.attributes.contains_key(&0x02));
            assert!(parent(&dies, dead).attributes.contains_key(&0x55));
            assert!(!parent(&dies, dead).attributes.contains_key(&0x11));
            let lists = find(".debug_rnglists");
            assert_eq!(lists.relocations.len(), 2);
            let mut starts: Vec<_> = lists
                .relocations
                .iter()
                .map(|relocation| {
                    assert_eq!(relocation.width, (bits / 8) as u8);
                    assert_eq!(relocation.target, DebugTarget::Symbol("physical".into()));
                    relocation.addend
                })
                .collect();
            starts.sort();
            assert_eq!(starts, [3, 19]);
            assert!(
                find(".debug_info")
                    .relocations
                    .iter()
                    .any(|relocation| relocation.target
                        == DebugTarget::Section(".debug_rnglists".into())
                        && relocation.width == 4)
            );
        }
    }
}

#[test]
fn foreign_source_scope_and_invalid_machine_ownership_are_rejected_before_section_publication() {
    let function = function();
    assert!(
        function
            .clone()
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: ScopeTree::new(vec![Scope::root()], Vec::new()).unwrap(),
                variables: vec![source("foreign", 19, None)],
                contracts: Vec::new()
            })
            .is_err()
    );
    let mut foreign = rows();
    foreign[0].1.scope = Some(19);
    assert!(sections(super::super::TEST_TARGET, &function, foreign).is_err());
    let mut unordered = rows();
    unordered.swap(1, 2);
    assert!(sections(super::super::TEST_TARGET, &function, unordered).is_err());
}

fn direct_children<'a>(dies: &'a [Die], owner: &Die) -> Vec<&'a Die> {
    dies.iter()
        .filter(|die| die.depth == owner.depth + 1 && parent(dies, die).offset == owner.offset)
        .collect()
}

fn signature_scalar(name: &str, bytes: u64, signed: bool) -> TypeNode {
    TypeNode {
        name: name.into(),
        layout: Layout {
            bytes,
            align: 1,
            sized: true,
            representation: Representation::Scalar(Carrier {
                primitive: Primitive::Integer { signed },
                bytes,
            }),
        },
        shape: Shape::Scalar(if signed {
            ScalarKind::Signed
        } else {
            ScalarKind::Unsigned
        }),
    }
}

fn signature_fixture() -> FunctionDebug {
    use super::super::collection::FunctionSignature;
    let nodes = vec![
        signature_scalar("same name", 2, true),
        signature_scalar("same name", 4, false),
        TypeNode {
            name: "Marker".into(),
            layout: Layout {
                bytes: 0,
                align: 1,
                sized: true,
                representation: Representation::Memory,
            },
            shape: Shape::Aggregate {
                fields: vec![],
                union: false,
                packed_align: None,
                tail_field: None,
            },
        },
    ];
    let signature = FunctionSignature {
        output: Some(TypeId(2)),
        inputs: vec![TypeId(0), TypeId(1), TypeId(0)],
        variadic: true,
    };
    let origin = InlineFunction {
        symbol: "inline".into(),
        name: "same display".into(),
        declaration: declaration(7),
        signature: FunctionSignature {
            output: Some(TypeId(0)),
            inputs: vec![TypeId(1), TypeId(0)],
            variadic: true,
        },
    };
    let source = |name: &str, scope, argument_index, root, bytes| SourceVariable {
        name: name.into(),
        scope,
        argument_index,
        declaration: declaration(19),
        description: SourceDescription::Whole(SourceValue::Constant {
            root,
            value: super::super::values::ConstantValue::Immediate {
                bytes: vec![7; bytes],
                addresses: vec![],
            },
        }),
    };
    FunctionDebug::new(
        "physical".into(),
        TypeCollection {
            roots: vec![TypeId(0), TypeId(1)],
            nodes,
        },
        vec![StorageView::Unavailable; 2],
        signature,
    )
    .unwrap()
    .publish_sources(FunctionSources {
        storage_space: 0,
        contracts: vec![],
        scopes: ScopeTree::new(
            vec![Scope::root(), inline(0, 0), inline(0, 0)],
            vec![origin],
        )
        .unwrap(),
        variables: vec![
            source("third", 0, Some(3), 0, 2),
            source("first", 0, Some(1), 0, 2),
            source("first_call", 1, Some(1), 1, 4),
            source("second_call", 2, Some(1), 1, 4),
            source("lexical", 2, None, 0, 2),
        ],
    })
    .unwrap()
}

#[test]
fn physical_and_inline_signatures_keep_order_void_distinction_and_shared_parameter_origins() {
    for bits in (8..=64).step_by(8) {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget::new(bits, endian).unwrap();
            let sections = sections(
                target,
                &signature_fixture(),
                vec![
                    (
                        0,
                        SourceLocation {
                            scope: Some(0),
                            ..SourceLocation::new("scopes.rs", 1, 1)
                        },
                    ),
                    (
                        5,
                        SourceLocation {
                            scope: Some(1),
                            ..SourceLocation::new("scopes.rs", 2, 1)
                        },
                    ),
                    (
                        13,
                        SourceLocation {
                            scope: Some(2),
                            ..SourceLocation::new("scopes.rs", 3, 1)
                        },
                    ),
                ],
            )
            .unwrap();
            let find = |name| {
                &sections
                    .iter()
                    .find(|section| section.name == name)
                    .unwrap()
                    .data
            };
            let dies = decode(
                find(".debug_info"),
                find(".debug_abbrev"),
                if endian == Endianness::Little {
                    ByteOrder::Little
                } else {
                    ByteOrder::Big
                },
            );
            let physical = dies
                .iter()
                .find(|die| die.attributes.get(&0x03) == Some(&Value::Text("physical".into())))
                .unwrap();
            let declared = direct_children(&dies, physical);
            assert_eq!(
                declared[..4].iter().map(|die| die.tag).collect::<Vec<_>>(),
                [0x05, 0x05, 0x05, 0x18]
            );
            assert_eq!(declared[0].attributes[&0x03], Value::Text("first".into()));
            assert!(!declared[1].attributes.contains_key(&0x03));
            assert!(!declared[1].attributes.contains_key(&0x02));
            assert_eq!(declared[2].attributes[&0x03], Value::Text("third".into()));
            assert_eq!(physical.attributes[&0x27], Value::Flag(true));
            let ty = |value: &Value| {
                let Value::Reference(offset) = value else {
                    panic!("missing type reference");
                };
                dies.iter().find(|die| die.offset == *offset).unwrap()
            };
            assert_eq!(
                ty(&physical.attributes[&0x49]).attributes[&0x03],
                Value::Text("Marker".into())
            );
            assert_eq!(
                ty(&declared[0].attributes[&0x49]).attributes[&0x0b],
                Value::Unsigned(2)
            );
            assert_eq!(
                ty(&declared[1].attributes[&0x49]).attributes[&0x0b],
                Value::Unsigned(4)
            );
            assert_eq!(declared[0].attributes[&0x49], declared[2].attributes[&0x49]);
            let origin = dies
                .iter()
                .find(|die| die.attributes.get(&0x6e) == Some(&Value::Text("inline".into())))
                .unwrap();
            let parameters = direct_children(&dies, origin);
            assert_eq!(
                parameters.iter().map(|die| die.tag).collect::<Vec<_>>(),
                [0x05, 0x05, 0x18]
            );
            assert_eq!(
                ty(&parameters[0].attributes[&0x49]).attributes[&0x0b],
                Value::Unsigned(4)
            );
            assert_eq!(
                ty(&origin.attributes[&0x49]).attributes[&0x0b],
                Value::Unsigned(2)
            );
            let calls: Vec<_> = dies.iter().filter(|die| die.tag == 0x1d).collect();
            assert_eq!(calls.len(), 2);
            for call in calls {
                assert_eq!(call.attributes[&0x31], Value::Reference(origin.offset));
                let instances = direct_children(&dies, call);
                assert_eq!(
                    instances[..3].iter().map(|die| die.tag).collect::<Vec<_>>(),
                    [0x05, 0x05, 0x18]
                );
                for slot in 0..2 {
                    assert_eq!(
                        instances[slot].attributes[&0x31],
                        Value::Reference(parameters[slot].offset)
                    );
                }
                assert!(!instances[1].attributes.contains_key(&0x49));
                assert!(!instances[1].attributes.contains_key(&0x02));
            }
        }
    }
}

#[test]
fn type_only_function_with_void_result_has_a_full_signature_and_no_fabricated_storage() {
    use super::super::collection::FunctionSignature;
    let function = FunctionDebug::new(
        "physical".into(),
        TypeCollection {
            roots: vec![],
            nodes: vec![signature_scalar("u32", 4, false)],
        },
        vec![],
        FunctionSignature {
            output: None,
            inputs: vec![TypeId(0), TypeId(0)],
            variadic: false,
        },
    )
    .unwrap();
    let sections = sections(
        super::super::TEST_TARGET,
        &function,
        vec![(
            0,
            SourceLocation {
                scope: Some(0),
                ..SourceLocation::new("scopes.rs", 1, 1)
            },
        )],
    )
    .unwrap();
    let find = |name| {
        &sections
            .iter()
            .find(|section| section.name == name)
            .unwrap()
            .data
    };
    let dies = decode(
        find(".debug_info"),
        find(".debug_abbrev"),
        ByteOrder::Little,
    );
    let physical = dies.iter().find(|die| die.tag == 0x2e).unwrap();
    assert!(!physical.attributes.contains_key(&0x49));
    let parameters = direct_children(&dies, physical);
    assert_eq!(
        parameters.iter().map(|die| die.tag).collect::<Vec<_>>(),
        [0x05, 0x05]
    );
    assert_eq!(
        parameters[0].attributes[&0x49],
        parameters[1].attributes[&0x49]
    );
    assert!(
        parameters
            .iter()
            .all(|die| !die.attributes.contains_key(&0x02))
    );
}

#[test]
fn shared_inline_origin_compares_reachable_types_across_different_collection_numbering() {
    use super::super::collection::FunctionSignature;
    let build = |symbol: &str, leading: bool, signed: bool| {
        let ty = TypeId(u32::from(leading));
        let mut nodes = Vec::new();
        if leading {
            nodes.push(signature_scalar("unrelated", 1, false));
        }
        nodes.push(signature_scalar("same", 4, signed));
        let signature = FunctionSignature {
            output: Some(ty),
            inputs: vec![ty],
            variadic: false,
        };
        FunctionDebug::new(
            symbol.into(),
            TypeCollection {
                roots: vec![],
                nodes,
            },
            vec![],
            FunctionSignature::default(),
        )
        .unwrap()
        .publish_sources(FunctionSources {
            storage_space: 0,
            scopes: ScopeTree::new(
                vec![Scope::root(), inline(0, 0)],
                vec![InlineFunction {
                    symbol: "shared".into(),
                    name: "shared".into(),
                    declaration: declaration(7),
                    signature,
                }],
            )
            .unwrap(),
            variables: vec![],
            contracts: vec![],
        })
        .unwrap()
    };
    let check = |functions: &[FunctionDebug]| {
        let lines: Vec<FnLines> = functions
            .iter()
            .map(|function| {
                (
                    function.symbol().into(),
                    SourceLocation::new("scopes.rs", 1, 1),
                    vec![(
                        0,
                        SourceLocation {
                            scope: Some(1),
                            ..SourceLocation::new("scopes.rs", 2, 1)
                        },
                    )],
                )
            })
            .collect();
        let sizes = functions
            .iter()
            .map(|function| (function.symbol().into(), 37))
            .collect();
        build_dwarf_sections(DebugUnitInput {
            target: super::super::TEST_TARGET,
            spaces: &DwarfAddressSpaces {
                default: 0,
                classes: HashMap::new(),
            },
            lines: &lines,
            functions,
            frame_registers: &HashMap::new(),
            producer: "forge",
            source: "scopes.rs",
            code_span: 74,
            function_sizes: &sizes,
            full: true,
        })
    };
    let functions = [build("first", false, false), build("second", true, false)];
    let sections = check(&functions).unwrap();
    let find = |name| {
        &sections
            .iter()
            .find(|section| section.name == name)
            .unwrap()
            .data
    };
    let dies = decode(
        find(".debug_info"),
        find(".debug_abbrev"),
        ByteOrder::Little,
    );
    let origins: Vec<_> = dies
        .iter()
        .filter(|die| die.attributes.get(&0x6e) == Some(&Value::Text("shared".into())))
        .collect();
    assert_eq!(origins.len(), 1);
    let parameter = direct_children(&dies, origins[0])[0];
    let instances: Vec<_> = dies
        .iter()
        .filter(|die| die.tag == 0x05 && die.attributes.contains_key(&0x31))
        .collect();
    assert_eq!(instances.len(), 2);
    assert!(
        instances
            .iter()
            .all(|die| die.attributes[&0x31] == Value::Reference(parameter.offset))
    );
    assert!(check(&[build("first", false, false), build("second", true, true)]).is_err());
}
