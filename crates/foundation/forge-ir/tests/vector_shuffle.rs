//! 混洗形状、掩码与二进制读取边界；目标指针和端序不能改变 lane 身份。
use forge_ir::*;

fn module(
    element: TypeId,
    len: u32,
    mask: &[u32],
    bits: u32,
    endian: Endianness,
) -> (Module, Inst) {
    let mut module = Module::new();
    let input_ty = module.types.vector_ty(element, len);
    let output_ty = module.types.vector_ty(element, mask.len() as u32);
    let mut b = FunctionBuilder::new(
        "shuffle",
        module.types.clone(),
        FunctionSignature::new(&[(input_ty, "a"), (input_ty, "b")], &[output_ty]),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (bits / 8, bits / 8));
    b.set_data_layout(layout);
    let (_, args) = b.create_entry_block();
    let value = b.shuffle_vector(args[0], args[1], mask);
    assert_eq!(b.value_type(value), Some(output_ty));
    b.ret(&[value]);
    let f = b.finish().unwrap();
    let ValueDef::Inst(inst, _) = *f.dfg.value_def(value).unwrap() else {
        unreachable!()
    };
    module.add_function(f);
    (module, inst)
}

#[test]
fn result_length_and_mask_survive_target_layouts_and_binary_roundtrip() {
    for bits in [16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for element in [
                TypeId::I8,
                TypeId::I32,
                TypeId::I64,
                TypeId::F32,
                TypeId::F64,
                TypeId::PTR,
            ] {
                for mask in [&[7, 0][..], &[7, 0, 5, 2], &[7, 0, 5, 2, 1, 6, 3, 4]] {
                    let (source, inst) = module(element, 4, mask, bits, endian);
                    let restored = Module::from_binary(&source.to_binary()).unwrap();
                    let f = restored.get_function(FuncRef::new(0));
                    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
                    let shape = VectorShuffle::decode_inst(
                        f.dfg.inst_data(inst),
                        &f.dfg,
                        &f.types.borrow(),
                    )
                    .unwrap();
                    assert_eq!(
                        shape.lanes,
                        mask.iter()
                            .copied()
                            .map(ShuffleLane::Index)
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(
                        f.types
                            .borrow()
                            .vector_len(f.dfg.value_type(shape.result).unwrap()),
                        Some(mask.len() as u32)
                    );
                    assert_eq!(restored.to_binary(), source.to_binary());
                }
            }
        }
    }
}

#[test]
fn malformed_masks_fail_verification_and_binary_loading() {
    let (source, inst) = module(TypeId::F32, 4, &[7, 0, 5, 2], 32, Endianness::Big);
    for mask in [
        vec![],
        vec![Immediate::Uint(7)],
        vec![Immediate::Uint(8); 4],
        vec![Immediate::Uint(u64::MAX); 4],
        vec![Immediate::Int(-2); 4],
        vec![Immediate::Int(1); 4],
        vec![Immediate::Type(TypeId::I32); 4],
    ] {
        let mut bad = Module::from_binary(&source.to_binary()).unwrap();
        let f = bad.get_function_mut(FuncRef::new(0));
        f.dfg.inst_mut(inst).immediates = mask.into();
        assert!(Verifier::with_ctx(f.types.clone()).verify(f).is_err());
        assert!(Module::from_binary(&bad.to_binary()).is_err());
    }
}

#[test]
fn poison_lane_is_preserved_in_the_mask() {
    let (mut source, inst) = module(TypeId::F32, 4, &[7, 0, 5, 2], 32, Endianness::Big);
    source
        .get_function_mut(FuncRef::new(0))
        .dfg
        .inst_mut(inst)
        .immediates[1] = Immediate::Int(-1);
    let restored = Module::from_binary(&source.to_binary()).unwrap();
    let f = restored.get_function(FuncRef::new(0));
    let shape =
        VectorShuffle::decode_inst(f.dfg.inst_data(inst), &f.dfg, &f.types.borrow()).unwrap();
    assert_eq!(
        shape.lanes,
        vec![
            ShuffleLane::Index(7),
            ShuffleLane::Poison,
            ShuffleLane::Index(5),
            ShuffleLane::Index(2)
        ]
    );
}

#[test]
fn malformed_shapes_are_rejected() {
    let (source, inst) = module(TypeId::F32, 4, &[7, 0, 5, 2], 32, Endianness::Big);
    for mode in 0..5 {
        let mut bad = Module::from_binary(&source.to_binary()).unwrap();
        let f = bad.get_function_mut(FuncRef::new(0));
        let data = f.dfg.inst_data(inst).clone();
        match mode {
            0 => {
                f.dfg.inst_mut(inst).operands.pop();
            }
            1 => {
                f.dfg.inst_mut(inst).results.clear();
            }
            2 => {
                f.dfg.set_value_type(data.operands[1], TypeId::I32);
            }
            3 => {
                f.dfg
                    .set_value_type(data.results[0], f.types.vector_ty(TypeId::F64, 4));
            }
            4 => {
                f.dfg.inst_mut(inst).flags = InstFlags::NUW;
            }
            _ => unreachable!(),
        }
        assert!(
            VectorShuffle::decode_inst(f.dfg.inst_data(inst), &f.dfg, &f.types.borrow()).is_err()
        );
        assert!(Verifier::with_ctx(f.types.clone()).verify(f).is_err());
        assert!(Module::from_binary(&bad.to_binary()).is_err());
    }
}

#[test]
fn llvm_text_retains_poison_and_changed_result_length() {
    let source = "define <2 x float> @shuffle(<4 x float> %a, <4 x float> %b) {\nentry:\n %s = shufflevector <4 x float> %a, <4 x float> %b, <2 x i32> <i32 7, i32 poison>\n ret <2 x float> %s\n}";
    let module = forge_ir_llvm::parse_module(source).unwrap();
    let f = module.get_function(FuncRef::new(0));
    let (_, inst) = f
        .dfg
        .insts()
        .find(|(_, d)| d.opcode == Opcode::ShuffleVector)
        .unwrap();
    let shape = VectorShuffle::decode_inst(inst, &f.dfg, &f.types.borrow()).unwrap();
    assert_eq!(
        shape.lanes,
        vec![ShuffleLane::Index(7), ShuffleLane::Poison]
    );
    assert_eq!(f.types.borrow().vector_len(f.return_types()[0]), Some(2));
    let printed =
        forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint).expect("print");
    assert!(
        printed.contains("<2 x i32> <i32 7, i32 poison>"),
        "{printed}"
    );
    let reparsed = forge_ir_llvm::parse_module(&printed).unwrap();
    let function = reparsed.get_function(FuncRef::new(0));
    let (_, instruction) = function
        .dfg
        .insts()
        .find(|(_, d)| d.opcode == Opcode::ShuffleVector)
        .unwrap();
    let restored =
        VectorShuffle::decode_inst(instruction, &function.dfg, &function.types.borrow()).unwrap();
    assert_eq!(restored.lanes, shape.lanes);
    assert_eq!(
        function
            .types
            .borrow()
            .vector_len(function.return_types()[0]),
        Some(2)
    );
    // 规范文本改变行列位置；保留语义并检查再次打印稳定，二进制往返另有逐字节回归。
    assert_eq!(
        forge_ir::text::TextExt::to_text(&reparsed, &forge_ir_llvm_text::LlvmPrint).expect("print"),
        printed
    );
}

#[test]
fn llvm_text_does_not_drop_invalid_mask_entries() {
    for mask in [
        "i32 7, i32 bad",
        "i32 7, i32 -2",
        "i32 7, i32 8",
        "i32 7, i64 0",
    ] {
        let source = format!(
            "define <2 x float> @shuffle(<4 x float> %a, <4 x float> %b) {{\nentry:\n %s = shufflevector <4 x float> %a, <4 x float> %b, <2 x i32> <{mask}>\n ret <2 x float> %s\n}}"
        );
        assert!(forge_ir_llvm::parse_module(&source).is_err(), "{mask}");
    }
}
