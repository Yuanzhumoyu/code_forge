//! 手工执行夹具显式声明目标布局；该工具不按 ISA 名推导地址宽度或端序。
pub fn target(
    isa: &str,
    layout: code_forge::ir::DataLayout,
    int_widths: &[u16],
) -> std::sync::Arc<code_forge::backend::TargetSpec> {
    std::sync::Arc::new(
        code_forge::backend::TargetSpec::new(
            isa.into(),
            None,
            layout,
            int_widths.to_vec(),
            code_forge::backend::TargetFeatures::new(),
        )
        .unwrap(),
    )
}
