//! 保存义务只选精确宽度模板，不能扩大搬运覆盖相邻保存槽。
use super::*;

pub(super) fn alignment(model: &IsaModel) -> Result<TokenStream, String> {
    let outside = model
        .machine_frame()
        .is_some_and(|f| f.layout == LayoutMode::FpOutside);
    Ok(quote! {
        fn saved_register_alignment(&self, reg: forge_ir::PReg) -> Result<u32, crate::IrError> {
            if #outside && __frame_push_pop(reg) { return Ok(1); }
            __frame_layout(reg, reg.class.bytes(), reg.class.bytes(), #outside).map(|layout| layout.align)
        }

        fn fixed_save_layout(
            &self, topology: &forge_ir::RegTopology, prefix: u32,
            entry: crate::machine::stack::StackBase,
        ) -> Result<crate::machine::saved_registers::SavedRegisters, crate::IrError> {
            // 固定保存发生在 FP 建立之前，必须以 SP 候选的对齐来布局。
            crate::machine::saved_registers::SavedRegisters::layout(
                self.fixed_saved_registers(), topology, prefix, entry, |reg| {
                    if #outside && __frame_push_pop(reg) { return Ok(1); }
                    __frame_layout(reg, reg.class.bytes(), reg.class.bytes(), true)
                        .map(|layout| layout.align)
                },
            )
        }
    })
}

/// push/pop 必须同时接受同一物理身份，布局和两个方向的发射共用判定。
pub(super) fn push_pop(infos: &[InstInfo]) -> Result<TokenStream, String> {
    let mut guards = Vec::new();
    for role in [Role::Push, Role::Pop] {
        let Ok(name) = role_name(infos, role) else {
            return Ok(quote! { fn __frame_push_pop(_: forge_ir::PReg) -> bool { false } });
        };
        let info = inst_info_by_name(infos, &name).ok_or("unknown push/pop instruction")?;
        if info.operands.len() != 1 || info.operands[0].2.kind != OperandKind::Reg {
            return Err("frame push/pop requires one register operand".into());
        }
        guards.push(super::super::register_encoding::accepts_expr(
            info.operands[0].2,
            quote! { encoded },
        ));
    }
    Ok(quote! {
        fn __frame_push_pop(reg: forge_ir::PReg) -> bool {
            <Reg as TryFrom<RegRef>>::try_from(RegRef::new(reg.class, reg.num)).ok()
                .is_some_and(|encoded| #(#guards)&&*)
        }
    })
}

/// disp 为 FP 坐标；每个模板独立选择基址，转换与指令选择共享同一结果。
pub(super) fn transfer(
    _infos: &[InstInfo],
    _model: &IsaModel,
    is_load: bool,
) -> Result<TokenStream, String> {
    Ok(quote! {
        let __address = crate::machine::frame::FrameAddress {
            fp: Some(__disp), sp: Some(__disp - __sp_disp),
        };
        __frame_emit(__preg, __preg.class.bytes(), __preg.class.bytes(), __address, false, #is_load, __sink)?;
    })
}
