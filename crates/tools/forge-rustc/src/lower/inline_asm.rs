//! MIR 汇编值保持源类型；机器寄存器的选择和载体转换属于后端。
use super::*;
use rustc_target::asm::InlineAsmRegOrRegClass;

pub(super) fn reg_suffix(reg: &InlineAsmRegOrRegClass) -> Option<String> {
    match reg {
        // 保留 rustc 的约束类名；目标自行声明可分配池、文本视图和修饰符。
        InlineAsmRegOrRegClass::RegClass(class) => Some(format!("@{}", class.name())),
        InlineAsmRegOrRegClass::Reg(reg) => Some(reg.name().into()),
    }
}

impl<'tcx> LowerCtxt<'tcx, '_> {
    /// 每条机器出口先捕获全部寄存器，再执行 Rust place 写回；任意出口都不能漏写。
    #[allow(clippy::too_many_arguments)] // 完整 MIR 汇编载荷：约束、输入、输出及 CFG 出口。
    pub(super) fn lower_asm_outputs(
        &mut self,
        constraints: &str,
        text: &str,
        inputs: &[Value],
        types: &[TypeId],
        places: &[Option<mir::Place<'tcx>>],
        fallthrough: Option<Block>,
        labels: &[(&str, Block, &[Value])],
    ) {
        let source = self.builder.current_block();
        let mut exits = Vec::new();
        let mut edge = |target| {
            let capture = self.builder.create_block();
            exits.push((capture, target));
            capture
        };
        let normal = fallthrough.map(&mut edge);
        let labels: Vec<_> = labels
            .iter()
            .map(|(name, target, _)| (*name, edge(*target), &[][..]))
            .collect();
        self.builder.switch_to_block(source);
        self.builder.asm_br(
            constraints,
            text,
            inputs,
            normal.map(|b| (b, &[][..])),
            &labels,
        );
        for (capture, target) in exits {
            self.builder.switch_to_block(capture);
            let outputs: Vec<_> = types
                .iter()
                .enumerate()
                .map(|(i, &ty)| self.builder.asm_result(i as u32, ty))
                .collect();
            for (place, value) in places.iter().zip(outputs) {
                if let Some(place) = place {
                    self.store_place(place, value);
                }
            }
            self.builder.jump(target, &[]);
        }
    }

    pub(super) fn asm_scalar_type(&self, ty: Ty<'tcx>) -> Option<TypeId> {
        let ir = map_type(ty, self.tcx, self.builder.type_ctx()).ok()?;
        match ty.kind() {
            ty::TyKind::Int(_)
            | ty::TyKind::Uint(_)
            | ty::TyKind::Float(_)
            | ty::TyKind::FnPtr(..) => Some(ir),
            ty::TyKind::RawPtr(..) => {
                // 胖指针的 map_type 同样返回 PTR；仅映射后的类型不足以判断形状。
                let size = layout_bytes(self.tcx, ty);
                (u64::from(size) == self.tcx.data_layout.pointer_size().bytes()).then_some(ir)
            }
            _ if ty.is_simd() => Some(ir),
            _ => None,
        }
    }
}
