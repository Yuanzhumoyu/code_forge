//! 独立读字节和表达式求值，不用编码器自己的整数辅助函数作为参照。
use super::*;
use code_forge::ir::Endianness;
use std::collections::HashMap;

fn read(bytes: &[u8], endian: Endianness) -> u64 {
    match endian {
        Endianness::Little => bytes.iter().rev().fold(0, |n, b| (n << 8) | u64::from(*b)),
        Endianness::Big => bytes.iter().fold(0, |n, b| (n << 8) | u64::from(*b)),
    }
}

fn scalar_function(
    symbol: &str,
    declaration: &SourceLocation,
    width: u8,
    pointer: bool,
    frame_offset: i64,
) -> instances::FunctionDebug {
    use collection::{
        Carrier, Layout, Primitive, Representation, ScalarKind, Shape, TypeCollection, TypeId,
        TypeNode,
    };
    use instances::{
        FrameObject, FunctionDebug, FunctionSources, SourceDescription, SourceValue,
        SourceVariable, StorageView,
    };
    use scopes::{Declaration, Scope, ScopeTree};
    let scalar = Layout {
        bytes: u64::from(width),
        align: 1,
        sized: true,
        representation: Representation::Scalar(Carrier {
            primitive: Primitive::Integer { signed: false },
            bytes: u64::from(width),
        }),
    };
    let mut nodes = vec![TypeNode {
        name: "usize".into(),
        layout: scalar.clone(),
        shape: Shape::Scalar(ScalarKind::Unsigned),
    }];
    let mut roots = vec![TypeId(0)];
    if pointer {
        nodes.push(TypeNode {
            name: "*const usize".into(),
            layout: Layout {
                representation: Representation::Scalar(Carrier {
                    primitive: Primitive::Pointer { address_space: 0 },
                    bytes: u64::from(width),
                }),
                ..scalar.clone()
            },
            shape: Shape::Pointer {
                pointee: TypeId(0),
                reference: false,
                mutable: false,
            },
        });
        roots.push(TypeId(1));
    }
    let drafts = roots
        .iter()
        .enumerate()
        .map(|(index, _)| StorageView::Direct {
            object: index as u32,
            offset: 0,
            storage: scalar.clone(),
        })
        .collect();
    let mut function = FunctionDebug::new(
        symbol.into(),
        TypeCollection { roots, nodes },
        drafts,
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    let sources = function
        .roots()
        .iter()
        .enumerate()
        .map(|(root, _)| SourceVariable {
            name: if root == 0 {
                "local".into()
            } else {
                "pointer".into()
            },
            argument_index: (root == 1).then_some(1),
            scope: 0,
            declaration: Declaration {
                file: declaration.file.as_ref().map(|file| file.to_string()),
                line: declaration.line,
                column: declaration.column,
            },
            description: SourceDescription::Whole(SourceValue::Place {
                root,
                projections: Vec::new(),
            }),
        })
        .collect();
    function = function
        .publish_sources(FunctionSources {
            storage_space: 0,
            scopes: ScopeTree::new(vec![Scope::root()], Vec::new()).unwrap(),
            variables: sources,
            contracts: Vec::new(),
        })
        .unwrap();
    function
        .resolve_locations(&[
            FrameObject {
                id: 0,
                offset: frame_offset,
                align: 1,
            },
            FrameObject {
                id: 1,
                offset: -31,
                align: 1,
            },
        ])
        .unwrap();
    function
}

fn sections_fixture(
    target: DwarfTarget,
    fns: &[FnLines],
    functions: &[instances::FunctionDebug],
    source: &str,
    code_span: u64,
    sizes: &HashMap<String, u64>,
    full: bool,
) -> Result<Vec<DebugSection>, String> {
    build_dwarf_sections(DebugUnitInput {
        target,
        spaces: &DwarfAddressSpaces {
            default: 0,
            classes: HashMap::new(),
        },
        lines: fns,
        functions,
        frame_registers: &functions
            .iter()
            .filter_map(|function| target.frame_register.map(|r| (function.symbol(), r)))
            .collect(),
        producer: "forge",
        source,
        code_span,
        function_sizes: sizes,
        full,
    })
}

#[test]
fn same_named_cgu_copies_keep_independent_frames_sources_and_code_ranges() {
    use instances::DebugTasks;
    use test_decode::{Value, decode};
    // 同名函数、类型编号和对象编号在两个 CGU 内均合法，不能成为跨对象的身份键。
    for bits in (8..=64).step_by(8) {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget {
                frame_register: Some(5),
                ..DwarfTarget::new(bits, endian).unwrap()
            };
            let mut objects = Vec::new();
            for (file, line, offset, size) in [("alpha.rs", 11, -17, 23), ("beta.rs", 37, -49, 61)]
            {
                let declaration = SourceLocation::new(file, line, 3);
                let function = scalar_function(
                    "generic_copy",
                    &declaration,
                    target.address_size,
                    false,
                    offset,
                );
                let mut task = DebugTasks::default();
                task.add(function).unwrap();
                task.add_line_entry("generic_copy", declaration);
                let mut object = DebugTasks::default();
                object.append(task).unwrap();
                objects.push((object, file, line, offset, size));
            }
            for (object, file, line, offset, size) in objects {
                let lines: Vec<_> = object
                    .line_entries()
                    .iter()
                    .map(|(name, location)| (name.clone(), location.clone(), Vec::new()))
                    .collect();
                let sections = sections_fixture(
                    target,
                    &lines,
                    object.functions(),
                    file,
                    size,
                    &HashMap::from([("generic_copy".into(), size)]),
                    true,
                )
                .unwrap();
                let section = |name| {
                    &sections
                        .iter()
                        .find(|section| section.name == name)
                        .unwrap()
                        .data
                };
                let dies = decode(
                    section(".debug_info"),
                    section(".debug_abbrev"),
                    target.expression().byte_order,
                );
                let function = dies.iter().find(|die| die.tag == 0x2e).unwrap();
                assert_eq!(
                    function.attributes[&0x03],
                    Value::Text("generic_copy".into())
                );
                assert_eq!(function.attributes[&0x12], Value::Unsigned(size));
                assert_eq!(function.attributes[&0x3b], Value::Unsigned(u64::from(line)));
                let local = dies.iter().find(|die| die.tag == 0x34).unwrap();
                // 独立解码最终 DW_OP_fbreg，不读取写入器中的帧结构作为预期值。
                let Value::Bytes(expression) = &local.attributes[&0x02] else {
                    panic!("variable location")
                };
                assert_eq!(expression[0], 0x91);
                let mut cursor = 1;
                assert_eq!(
                    test_decode::leb(expression, &mut cursor, true) as i64,
                    offset
                );
                assert!(
                    section(".debug_line_str")
                        .windows(file.len())
                        .any(|part| part == file.as_bytes())
                );
                let other = if file == "alpha.rs" {
                    "beta.rs"
                } else {
                    "alpha.rs"
                };
                assert!(
                    !section(".debug_line_str")
                        .windows(other.len())
                        .any(|part| part == other.as_bytes())
                );
            }
        }
    }
}

#[test]
fn source_frames_use_each_final_function_register_and_keep_missing_locations_unavailable() {
    use test_decode::{Value, decode};
    // 同一目标上的函数可以采用不同帧基址；缺失 CFI 不能借用另一个函数或目标默认值。
    for bits in (8..=64).step_by(8) {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget {
                frame_register: Some(99),
                ..DwarfTarget::new(bits, endian).unwrap()
            };
            let names = ["small", "extended", "unavailable"];
            let lines: Vec<FnLines> = names
                .iter()
                .map(|name| {
                    (
                        name.to_string(),
                        SourceLocation::new("frames.rs", 1, 1),
                        vec![],
                    )
                })
                .collect();
            let functions: Vec<_> = lines
                .iter()
                .map(|(name, location, _)| {
                    scalar_function(name, location, target.address_size, false, -63)
                })
                .collect();
            let sections = build_dwarf_sections(DebugUnitInput {
                target,
                spaces: &DwarfAddressSpaces {
                    default: 0,
                    classes: HashMap::new(),
                },
                lines: &lines,
                functions: &functions,
                frame_registers: &HashMap::from([("small", 6), ("extended", 706)]),
                producer: "forge",
                source: "frames.rs",
                code_span: 111,
                function_sizes: &names.map(|name| (name.to_string(), 37)).into(),
                full: true,
            })
            .unwrap();
            let data = |name| &sections.iter().find(|s| s.name == name).unwrap().data;
            let dies = decode(
                data(".debug_info"),
                data(".debug_abbrev"),
                target.expression().byte_order,
            );
            for (name, frame) in names
                .into_iter()
                .zip([vec![0x56], vec![0x90, 0xc2, 0x05], vec![]])
            {
                let index = dies
                    .iter()
                    .position(|die| {
                        die.tag == 0x2e
                            && die.attributes.get(&0x03) == Some(&Value::Text(name.into()))
                    })
                    .unwrap();
                assert_eq!(dies[index].attributes[&0x40], Value::Bytes(frame.clone()));
                let local = dies[index + 1..]
                    .iter()
                    .take_while(|die| die.depth > dies[index].depth)
                    .find(|die| die.tag == 0x34)
                    .unwrap();
                assert_eq!(local.attributes.contains_key(&0x02), !frame.is_empty());
            }
        }
    }
}

#[test]
fn sections_follow_target_width_and_endian() {
    use test_decode::{Value, decode};
    for bits in (8..=64).step_by(8) {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget::new(bits, endian).unwrap();
            let width = (bits / 8) as usize;
            let fns = vec![(
                "probe".into(),
                SourceLocation::new("probe.rs", 7, 1),
                vec![(17, SourceLocation::new("probe.rs", 9, 3))],
            )];
            let sizes = HashMap::from([("probe".into(), 37)]);
            let functions = [scalar_function("probe", &fns[0].1, width as u8, true, -63)];
            let sections =
                sections_fixture(target, &fns, &functions, "probe.rs", 37, &sizes, true).unwrap();
            let find = |name: &str| sections.iter().find(|s| s.name == name).unwrap();
            let line = &find(".debug_line").data;
            let addresses = |section: &DebugSection| {
                section
                    .relocations
                    .iter()
                    .filter(|r| {
                        matches!(r.target, code_forge::forge_object::DebugTarget::Symbol(_))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            };
            assert_eq!(read(&line[..4], endian), (line.len() - 4) as u64);
            assert_eq!(read(&line[4..6], endian), 5);
            assert_eq!(line[6], width as u8);
            let relocs = addresses(find(".debug_line"));
            assert_eq!(relocs.len(), 2);
            for (reloc, addend) in relocs.iter().zip([0, 17]) {
                assert_eq!(
                    &line[reloc.offset - 3..reloc.offset],
                    &[0, (1 + width) as u8, 2]
                );
                assert_eq!(read(&line[reloc.offset..reloc.offset + width], endian), 0);
                assert_eq!(reloc.addend, addend);
                assert_eq!(reloc.width as usize, width);
            }
            let info = find(".debug_info");
            assert_eq!(info.data[7], width as u8);
            let dies = decode(
                &info.data,
                &find(".debug_abbrev").data,
                target.expression().byte_order,
            );
            assert_eq!(dies[0].tag, 0x11);
            assert_eq!(dies[0].attributes[&0x12], Value::Unsigned(37));
            let subprogram = dies.iter().find(|die| die.tag == 0x2e).unwrap();
            assert_eq!(subprogram.attributes[&0x12], Value::Unsigned(37));
            let scalar = dies.iter().find(|die| die.tag == 0x24).unwrap();
            assert_eq!(scalar.attributes[&0x0b], Value::Unsigned(width as u64));
            assert_eq!(scalar.attributes[&0x3e], Value::Unsigned(7));
            let pointer = dies.iter().find(|die| die.tag == 0x0f).unwrap();
            assert_eq!(pointer.attributes[&0x0b], Value::Unsigned(width as u64));
            assert_eq!(pointer.attributes[&0x49], Value::Reference(scalar.offset));
            assert_eq!(addresses(info).len(), 2);
            let aranges = find(".debug_aranges");
            assert_eq!(read(&aranges.data[4..6], endian), 2);
            assert_eq!(aranges.data[10], width as u8);
            let offset = addresses(aranges)[0].offset;
            assert_eq!(offset % (width * 2), 0);
            assert_eq!(
                read(&aranges.data[offset + width..offset + width * 2], endian),
                37
            );
            assert!(aranges.data[offset + width * 2..].iter().all(|b| *b == 0));
            let refs: Vec<_> = sections
                .iter()
                .flat_map(|section| {
                    section.relocations.iter().filter_map(|r| match &r.target {
                        code_forge::forge_object::DebugTarget::Section(dest) => {
                            assert_eq!(r.width, 4);
                            assert_eq!(r.addend, 0);
                            assert_eq!(&section.data[r.offset..r.offset + 4], &[0; 4]);
                            Some((section.name.as_str(), dest.as_str()))
                        }
                        _ => None,
                    })
                })
                .collect();
            for pair in [
                (".debug_info", ".debug_abbrev"),
                (".debug_info", ".debug_line"),
                (".debug_line", ".debug_line_str"),
                (".debug_aranges", ".debug_info"),
            ] {
                assert_eq!(refs.iter().filter(|value| **value == pair).count(), 1);
            }
            assert_eq!(refs.len(), 4);
        }
    }
}

fn leb(expr: &[u8], at: &mut usize, signed: bool) -> u64 {
    let mut n = 0u64;
    let mut shift = 0;
    loop {
        let b = expr[*at];
        *at += 1;
        n |= u64::from(b & 0x7f) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            return if signed && b & 0x40 != 0 {
                n | (u64::MAX << shift)
            } else {
                n
            };
        }
    }
}

#[test]
fn aligned_locations_match_addresses_for_every_frame_low_bit() {
    use types::{DebugLocation, ObjectAddress, StorageLocation};
    for bits in (8..=64).step_by(8) {
        let target = DwarfTarget {
            frame_register: Some(706),
            ..DwarfTarget::new(bits, Endianness::Big).unwrap()
        };
        for align in [1u64, 2, 8, 16, 32] {
            for low in 0..align {
                let frame = 192 + low;
                let recipe = recipe::ValueRecipe::frame(DebugLocation {
                    storage: StorageLocation::Frame { offset: -65, align },
                    storage_bytes: 8,
                    object: ObjectAddress::Direct { offset: 0 },
                    metadata: None,
                })
                .unwrap();
                let expression = recipe.encode(target.expression(), 0).unwrap().unwrap();
                let mut read = |_, _, _| -> Result<u64, String> {
                    panic!("direct address read memory");
                };
                assert_eq!(
                    recipe::tests::run(&expression, target.expression(), frame, &mut read, 0)
                        .unwrap(),
                    Some((frame - 65).next_multiple_of(align))
                );
            }
        }
    }
}

#[test]
fn indirect_locations_dereference_after_alignment_using_target_address_width() {
    use types::{DebugLocation, ObjectAddress, StorageLocation};
    for bits in (8..=64).step_by(8) {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget {
                frame_register: Some(706),
                ..DwarfTarget::new(bits, endian).unwrap()
            };
            for align in [1u64, 2, 8, 16, 32] {
                for low in 0..align {
                    let frame = 192 + low;
                    let recipe = recipe::ValueRecipe::frame(DebugLocation {
                        storage: StorageLocation::Frame { offset: -65, align },
                        storage_bytes: 8,
                        object: ObjectAddress::Direct { offset: 0 },
                        metadata: None,
                    })
                    .unwrap()
                    .read(0, u64::from(target.address_size))
                    .unwrap();
                    let expression = recipe.encode(target.expression(), 0).unwrap().unwrap();
                    let mut read = |space, address, bytes| {
                        assert_eq!(
                            (space, address, bytes),
                            (0, (frame - 65).next_multiple_of(align), target.address_size)
                        );
                        Ok(37)
                    };
                    assert_eq!(
                        recipe::tests::run(&expression, target.expression(), frame, &mut read, 0)
                            .unwrap(),
                        Some(37)
                    );
                }
            }
        }
    }
}

#[test]
fn target_limits_and_unknown_frame_register_are_explicit() {
    use types::{DebugLocation, ObjectAddress, StorageLocation};
    for width in 1..=8 {
        assert!(DwarfTarget::new(width * 8, Endianness::Little).is_ok());
    }
    for bits in [0, 7, 65, 128] {
        assert!(DwarfTarget::new(bits, Endianness::Little).is_err());
    }
    let target = DwarfTarget::new(8, Endianness::Little).unwrap();
    let recipe = recipe::ValueRecipe::frame(DebugLocation {
        storage: StorageLocation::Frame {
            offset: -3,
            align: 1,
        },
        storage_bytes: 1,
        object: ObjectAddress::Direct { offset: 0 },
        metadata: None,
    })
    .unwrap();
    assert!(recipe.encode(target.expression(), 0).unwrap().is_none());
    let fns = vec![("f".into(), SourceLocation::line_only(1), vec![])];
    let sizes = HashMap::from([("f".into(), 255)]);
    assert!(sections_fixture(target, &fns, &[], "f", 255, &sizes, false).is_ok());
    assert!(sections_fixture(target, &fns, &[], "f", 256, &sizes, false).is_err());
}

#[test]
fn many_source_files_share_ids_between_lines_and_declarations() {
    // 每个窄地址目标的代码仍在 255 字节内，文件号却超过 255，二者不能混淆。
    let locations: Vec<_> = (0..300)
        .map(|n| SourceLocation::new(&format!("source/{n:03}.rs"), 7, n + 1))
        .collect();
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = DwarfTarget::new(bits, endian).unwrap();
            let width = (bits / 8) as usize;
            let fns: Vec<FnLines> = locations
                .iter()
                .enumerate()
                .map(|(n, loc)| (format!("f{n:03}"), loc.clone(), vec![]))
                .collect();
            let functions = [scalar_function("f000", &locations[299], 1, false, -63)];
            let sizes = fns
                .iter()
                .map(|(symbol, _, _)| (symbol.clone(), 2))
                .collect();
            let sections =
                sections_fixture(target, &fns, &functions, "root.rs", 2, &sizes, true).unwrap();
            let find = |name| sections.iter().find(|s| s.name == name).unwrap();
            let strings = &find(".debug_line_str").data;
            let line = find(".debug_line");
            // DWARF5 头：文件 format_count/path/form 后是 ULEB128 条目数。
            let mut at = 35;
            assert_eq!(leb(&line.data, &mut at, false), 301);
            let offsets: Vec<_> = line
                .relocations
                .iter()
                .filter(|r| matches!(r.target, code_forge::forge_object::DebugTarget::Section(_)))
                .collect();
            assert_eq!(offsets.len(), 301);
            for (n, reloc) in offsets.iter().enumerate() {
                assert_eq!(reloc.width, 4);
                assert_eq!(reloc.offset, at + n * 4);
                let tail = &strings[reloc.addend as usize..];
                let path = &tail[..tail.iter().position(|b| *b == 0).unwrap()];
                let expected = if n == 0 {
                    "root.rs".into()
                } else {
                    format!("source/{:03}.rs", n - 1)
                };
                assert_eq!(path, expected.as_bytes());
            }
            at += 301 * 4;
            assert_eq!(at, 12 + read(&line.data[8..12], endian) as usize);
            for n in 1..=300 {
                assert_eq!(&line.data[at..at + 3], &[0, (1 + width) as u8, 2]);
                at += 3 + width;
                assert_eq!(line.data[at], 4);
                at += 1;
                assert_eq!(leb(&line.data, &mut at, false), n);
                assert_eq!(line.data[at], 5);
                at += 1;
                assert_eq!(leb(&line.data, &mut at, false), n);
                assert_eq!(&line.data[at..at + 8], &[3, 6, 1, 2, 2, 0, 1, 1]);
                at += 8;
            }
            assert_eq!(at, line.data.len());
            // 属性顺序由 abbrev 给出；独立解码器核对名字和 decl_file，
            // 不能把名字后的字节假设成文件编号。
            let dies = test_decode::decode(
                &find(".debug_info").data,
                &find(".debug_abbrev").data,
                target.expression().byte_order,
            );
            for name in ["f299", "local"] {
                let die = dies
                    .iter()
                    .find(|die| {
                        die.attributes.get(&3) == Some(&test_decode::Value::Text(name.into()))
                    })
                    .unwrap();
                assert_eq!(die.attributes[&0x3a], test_decode::Value::Unsigned(300));
            }
        }
    }
    let forward = SourceFiles::new("root.rs", locations.iter()).unwrap();
    let reverse = SourceFiles::new("root.rs", locations.iter().rev()).unwrap();
    assert_eq!(forward.strings, reverse.strings);
    assert_eq!(forward.offsets, reverse.offsets);
}
