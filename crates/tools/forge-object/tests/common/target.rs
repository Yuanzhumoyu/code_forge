//! 对象内容夹具的独立数据模型；不声称这些填充字节能在所选对象架构执行。
pub fn target(config: &forge_object::TargetConfig) -> std::sync::Arc<forge_codegen::TargetSpec> {
    // 对象夹具也使用目标地址宽度；宿主或固定32位布局不能替目标补猜指针槽。
    let pointer_bytes = u32::from(config.architecture().address_size().unwrap().bytes());
    let layout = forge_ir::DataLayout {
        endianness: if config.endianness() == object::Endianness::Little {
            forge_ir::Endianness::Little
        } else {
            forge_ir::Endianness::Big
        },
        mangling: forge_ir::ir::data_layout::Mangling::Elf,
        pointer_layout: [(0, (pointer_bytes, pointer_bytes))].into(),
        integer_alignments: [(32, 4)].into(),
        float_alignments: Default::default(),
        vector_alignments: Default::default(),
        aggregate_align: 0,
        native_integer_widths: vec![32],
        stack_align: 0,
    };
    std::sync::Arc::new(
        forge_codegen::TargetSpec::new(
            "object-content-fixture".into(),
            None,
            layout,
            vec![32],
            forge_codegen::TargetFeatures::new(),
        )
        .unwrap()
        .with_object_target(Some(std::sync::Arc::new(config.clone())))
        .unwrap(),
    )
}
