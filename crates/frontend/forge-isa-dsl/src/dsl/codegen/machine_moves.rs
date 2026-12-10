//! 寄存器搬运与回填共用物理拓扑；编号、类别名称均不能代替存储身份。
use super::InstInfo;
use super::moves::MoveTable;
use super::register_encoding;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

pub(super) fn helpers() -> TokenStream {
    quote! {
        fn __machine_topology() -> &'static forge_ir::RegTopology {
            static TOPOLOGY: std::sync::OnceLock<forge_ir::RegTopology> = std::sync::OnceLock::new();
            TOPOLOGY.get_or_init(||
                <RegInfo as crate::machine::reg_info::TargetRegInfo>::register_topology(&RegInfo))
        }

        fn __machine_views(
            reg: forge_ir::PReg, classes: &[forge_ir::RegClass], write: bool,
        ) -> Vec<Reg> {
            let Some(origin) = __machine_topology().get(reg) else { return Vec::new(); };
            // 缓存排序后的目录，避免每次回填都复制完整 HashMap。排序只用于确定性，
            // 候选资格由资源、起点及写入边界决定，跨类别别名必须由后端声明。
            __machine_register_views().iter()
                .filter(|(p, s)| classes.contains(&p.class)
                    && s.value.resource == origin.value.resource
                    && s.value.start == origin.value.start
                    && (!write || origin.write.contains(s.write)))
                .filter_map(|(p, _)| <Reg as TryFrom<RegRef>>::try_from(RegRef::new(p.class, p.num)).ok())
                .collect()
        }

        fn __machine_register_views() -> &'static [(forge_ir::PReg, forge_ir::RegStorage)] {
            static VIEWS: std::sync::OnceLock<Vec<(forge_ir::PReg, forge_ir::RegStorage)>> = std::sync::OnceLock::new();
            VIEWS.get_or_init(|| __machine_topology().views())
        }

        fn __move_locations(operand: crate::machine::inst::MoveOperand) -> Vec<forge_ir::PReg> {
            match operand {
                crate::machine::inst::MoveOperand::Physical(p) =>
                    __machine_topology().get(p).map(|_| vec![p]).unwrap_or_default(),
                // 占位值必须来自真实声明；后续 OperandBind 保留虚拟值身份。
                crate::machine::inst::MoveOperand::Virtual(class) => {
                    static CLASSES: std::sync::OnceLock<Vec<crate::machine::isa_info::RegisterClassInfo>> = std::sync::OnceLock::new();
                    CLASSES.get_or_init(|| <RegInfo as crate::machine::reg_info::TargetRegInfo>::register_classes(&RegInfo))
                        .iter().find(|c| c.reg_class == class)
                        .map(|c| c.allocatable.iter().map(|n| forge_ir::PReg::new(*n, class)).collect())
                        .unwrap_or_default()
                },
            }
        }

        fn __register_placeholder(classes: &[forge_ir::RegClass], accepts: fn(Reg) -> bool)
            -> Result<Reg, crate::IrError> {
            __machine_register_views().iter()
                .filter(|(p, _)| classes.contains(&p.class))
                .filter_map(|(p, _)| <Reg as TryFrom<RegRef>>::try_from(RegRef::new(p.class, p.num)).ok())
                .find(|r| accepts(*r))
                .ok_or_else(|| crate::IrError::Unsupported(format!(
                    "no declared placeholder accepted by register slot {classes:?}")))
        }

        /// 类过滤即接受条件的快路径（v28 S1.2）：**不要**为它再生成闭包。
        /// 与 `__register_placeholder(classes, |_| true)` 逐位等价——生成器只用后者
        /// 处理寄存器编码表（`registers`）这类严格于类过滤的槽。
        fn __register_placeholder_any(classes: &[forge_ir::RegClass])
            -> Result<Reg, crate::IrError> {
            __machine_register_views().iter()
                .filter(|(p, _)| classes.contains(&p.class))
                .find_map(|(p, _)| <Reg as TryFrom<RegRef>>::try_from(RegRef::new(p.class, p.num)).ok())
                .ok_or_else(|| crate::IrError::Unsupported(format!(
                    "no declared placeholder accepted by register slot {classes:?}")))
        }
    }
}

pub(super) fn gen_reg_move(infos: &[InstInfo]) -> Result<TokenStream, String> {
    let moves = MoveTable::collect(infos)?;
    let mut attempts = Vec::new();
    for arm in moves.register_candidates() {
        let vn = &arm.vn;
        let info = infos
            .iter()
            .find(|i| i.vn == *vn)
            .expect("move instruction");
        let locals: Vec<_> = (0..info.operands.len())
            .map(|i| format_ident!("__move_field_{i}"))
            .collect();
        let fields = info
            .operands
            .iter()
            .zip(&locals)
            .map(|((_, field, _, _), local)| quote! { #field: #local });
        let mut body = quote! {
            let instruction = Inst::#vn { #(#fields),* };
            match encode(&instruction) {
                Ok(_) => return Ok(instruction),
                Err(error) => last_error = Some(format!("{error:?}")),
            }
        };
        let mut virtual_checks = Vec::new();
        for ((_, field, slot, _), local) in info.operands.iter().zip(&locals).rev() {
            let write = *field == arm.dst;
            let origin = if write {
                quote! { destination }
            } else {
                quote! { source }
            };
            let classes = slot.classes().expect("register move slots");
            let accepts = register_encoding::accepts_expr(slot, quote! { #local });
            // 多宽度指令由实际操作数决定编码宽度；固定槽的语义宽度由 data_width
            // 决定（例如同一个浮点编码槽可同时用于单精度、双精度）。
            let enough = if classes.len() > 1 {
                quote! { <Reg as forge_ir::PhysReg>::class(#local).bits() >= width }
            } else {
                quote! { true }
            };
            let operand = if write {
                quote! { dst }
            } else {
                quote! { src }
            };
            let locations = if write {
                quote! { destinations }
            } else {
                quote! { sources }
            };
            // 分配前没有操作数子集约束：选出的指令必须覆盖该虚拟类的全部
            // 可分配落点，否则合法占位会掩盖分配后才暴露的编码缺口。
            virtual_checks.push(quote! {
                (!matches!(#operand, crate::machine::inst::MoveOperand::Virtual(_))
                    || #locations.iter().all(|p| __machine_views(*p, &[#(#classes),*], #write)
                        .into_iter().any(|#local| #accepts && #enough)))
            });
            body = quote! {
                for #local in __machine_views(#origin, &[#(#classes),*], #write) {
                    if #accepts && #enough { #body }
                }
            };
        }
        let capacity = arm.width;
        let requires = &arm.requires;
        attempts.push(quote! {
            if width <= #capacity #(&& features.contains(#requires))* #(&& #virtual_checks)* {
                for &destination in &destinations {
                    for &source in &sources { #body }
                }
            }
        });
    }
    Ok(quote! {
        let destinations = __move_locations(dst);
        let sources = __move_locations(src);
        let mut last_error: Option<String> = None;
        if width != 0 { #(#attempts)* }
        Err(crate::IrError::Unsupported(format!(
            "no encodable register move: {dst:?} <- {src:?}, width={width}, features={features:?}, encoding={last_error:?}"
        )))
    })
}
