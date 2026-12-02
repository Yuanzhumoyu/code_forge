//! 调用规划只消费真实类型或已物化计划，不从栈槽宽度猜测值形状。
use super::LowerCtx;
use crate::machine::call_plan::CallRequest;
use forge_abi_model::{AbiPlan, DeclAttrs, TyView};
use forge_ir::{IrError, TypeId, XReg};

impl LowerCtx {
    /// 固定辅助调用的保存规则按实际被调方 ABI 查询，不继承当前函数或 IR 调用点。
    /// 此查询只取签名无关的物理破坏集；参数与返回的固定搬运由序列声明负责。
    pub fn call_clobbers_for(&self, conv: &str) -> Result<Vec<forge_ir::RegClobber>, IrError> {
        let store = self
            .type_store
            .as_ref()
            .ok_or_else(|| IrError::Internal("辅助调用缺少目标类型布局".into()))?;
        store.layout(TypeId::PTR)?;
        let request = CallRequest::new(conv, TyView::from_ir_type(store, TypeId::PTR));
        let plan = self.conv.plan_call(&request).map_err(|error| {
            IrError::capability("ABI_PLAN_UNAVAILABLE", format!("辅助调用 {conv}: {error}"))
        })?;
        Ok(plan.clobbers.iter().map(|reg| reg.physical()).collect())
    }

    /// args 只含语言实参，不含间接调用的目标地址；属性索引与该切片一致。
    /// 物化计划已经保留聚合拆分及隐藏参数，不能再按拆分后的签名分类。
    pub fn call_plan(&self, args: &[XReg], results: &[XReg]) -> Result<AbiPlan, IrError> {
        if let Some(plan) = self
            .conv
            .current_inst
            .and_then(|id| self.conv.materialized_calls.get(id))
        {
            return Ok(plan.clone());
        }
        let request = self.call_request(args, results)?;
        self.conv.plan_call(&request).map_err(|error| {
            IrError::capability("SPEC_MOVE_TABLE_GAP", format!("ISA-DSL call: {error}"))
        })
    }

    fn call_request(&self, args: &[XReg], results: &[XReg]) -> Result<CallRequest, IrError> {
        if self.current_param_attrs.len() > args.len() {
            return Err(IrError::Internal("调用参数属性超出实参数量".into()));
        }
        let store = self
            .type_store
            .as_ref()
            .ok_or_else(|| IrError::Internal("调用规划缺少目标类型布局".into()))?;
        // 先走 checked 布局，防止未知类型、递归对象或大小溢出进入不变量投影接口。
        // 可伸缩对象的最小大小不能代表 ABI 传输大小，需先物化为明确的间接表示。
        let shape = |ty: TypeId| {
            let layout = store.layout(ty)?;
            if !layout.fixed {
                return Err(IrError::capability(
                    "ABI_SCALABLE_CALL",
                    format!("调用类型 {ty:?} 没有固定对象布局，需要先物化 ABI 表示"),
                ));
            }
            Ok(TyView::from_ir_type(store, ty))
        };
        let value_type = |value: &XReg| {
            self.desc_of(value)
                .map(|d| d.ty)
                .ok_or_else(|| IrError::Internal(format!("调用值 {value:?} 缺少类型描述")))
        };
        let mut shapes = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let ty = value_type(arg)?;
            if let Some(byval) = self.current_param_attrs.get(index).and_then(|a| a.byval) {
                // byval 的 IR 实参仍是地址，但规则必须看所指对象，不能按指针分类。
                shape(ty)?;
                if !matches!(
                    store.get(ty),
                    forge_ir::ir::types::TypeEntry::Pointer { .. }
                ) {
                    return Err(IrError::Internal("byval 实参必须是地址".into()));
                }
                shapes.push(shape(byval)?);
            } else {
                shapes.push(shape(ty)?);
            }
        }
        let rets = results
            .iter()
            .map(|value| shape(value_type(value)?))
            .collect::<Result<_, IrError>>()?;
        let attrs = self
            .current_param_attrs
            .iter()
            .map(|a| DeclAttrs {
                // 对象形状已投影；标记要求完整物化片段，不另行覆盖对象大小或落点。
                byval: a.byval.is_some(),
                sret: a.sret.is_some(),
                inreg: a.inreg,
                consecutive: a.consecutive,
                zeroext: a.zeroext,
                signext: a.signext,
                align: (a.align > 0).then_some(a.align),
            })
            .collect();
        Ok(CallRequest {
            pointer: shape(TypeId::PTR)?,
            conv: self.conv.name.clone(),
            args: shapes,
            attrs,
            rets,
            variadic: self.current_func_ref.and_then(|f| self.conv.variadic_of(f)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::{DataLayout, RegClass, TypeContext};

    fn context(bits: u32, endian: &str) -> (LowerCtx, TypeContext) {
        let types = TypeContext::new();
        types.borrow_mut().data_layout =
            DataLayout::parse(&format!("{endian}-p:{bits}:8-i16:16-i32:32-f32:32")).unwrap();
        let mut ctx = LowerCtx::new();
        ctx.type_store = Some(types.borrow());
        (ctx, types)
    }

    fn value(ctx: &mut LowerCtx, ty: TypeId) -> XReg {
        let reg = ctx.alloc_xreg(RegClass::GPR(32));
        ctx.set_value_desc(reg, ty);
        reg
    }

    #[test]
    fn materialized_calls_are_selected_by_exact_instruction() {
        use forge_abi_model::{HiddenSlots, RetLoc, rules_pod::PositionRule};
        use forge_ir::Inst;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let plan = AbiPlan {
            conv: "test".into(),
            revision: None,
            variadic: false,
            position: PositionRule::ByClass,
            args: vec![],
            ret: RetLoc::Void,
            ret_parts: vec![],
            stack: Default::default(),
            callee_saved: Default::default(),
            hidden: HiddenSlots::default(),
            clobbers: vec![],
            callee_pop_bytes: 0,
            va_area: None,
            widen_to_bits: None,
            note: None,
        };
        let (mut ctx, _) = context(32, "E");
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        ctx.conv.planner = Some(Arc::new(move |_: &CallRequest| {
            observed.fetch_add(1, Ordering::SeqCst);
            Err(crate::machine::call_plan::CallPlanError::NoPlanner)
        }));
        ctx.conv
            .materialized_calls
            .insert(Inst::new(3), plan.clone());
        let mut other = plan.clone();
        other.note = Some("second".into());
        ctx.conv
            .materialized_calls
            .insert(Inst::new(47), other.clone());
        for (id, expected) in [(3, &plan), (47, &other)] {
            ctx.conv.current_inst = Some(Inst::new(id));
            let mut returned = ctx.call_plan(&[], &[]).unwrap();
            assert_eq!(&returned, expected);
            returned.note = Some("local edit".into());
            assert_eq!(&ctx.conv.materialized_calls[Inst::new(id)], expected);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "物化计划不能重新规划");
        ctx.conv.materialized_calls.remove(Inst::new(3));
        for id in [0, 3, 17, 99] {
            ctx.conv.current_inst = Some(Inst::new(id));
            assert!(ctx.call_plan(&[], &[]).is_err());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 4, "空洞不得继承相邻调用计划");
        ctx.conv.current_inst = Some(Inst::new(47));
        assert_eq!(ctx.call_plan(&[], &[]).unwrap(), other);
        // 辅助调用只能查自己的 ABI；即使当前指令已物化，仍须调用 planner。
        assert!(ctx.call_clobbers_for("resolver").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn request_distinguishes_pointer_object_and_register_widths() {
        for bits in [8, 16, 32, 64, 128] {
            for endian in ["e", "E"] {
                let (mut ctx, types) = context(bits, endian);
                let vector = types.vector_ty(TypeId::I16, 3);
                let pair = types
                    .borrow_mut()
                    .struct_anon(vec![TypeId::F32, TypeId::F32], false);
                ctx.type_store = Some(types.borrow());
                let pointer = value(&mut ctx, TypeId::PTR);
                let float = value(&mut ctx, TypeId::F32);
                let result = value(&mut ctx, vector);
                ctx.current_param_attrs = vec![forge_ir::ParamAttributes {
                    byval: Some(pair),
                    align: 8,
                    inreg: true,
                    ..Default::default()
                }];
                let request = ctx.call_request(&[pointer, float], &[result]).unwrap();
                assert_eq!(request.pointer.size, bits / 8);
                assert_eq!(request.args[0].size, 8);
                let forge_abi_model::TyKind::Aggregate { fields } = &request.args[0].kind else {
                    panic!("byval 必须保留聚合形状");
                };
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[1].offset, 4);
                assert_eq!(request.args[1].size, 4);
                assert_eq!(
                    request.rets[0].size,
                    types.borrow().layout(vector).unwrap().size
                );
                assert!(request.attrs[0].byval);
                assert_eq!(request.attrs[0].align, Some(8));
                assert!(request.attrs[0].inreg);
            }
        }
    }

    #[test]
    fn missing_descriptions_and_layouts_fail_before_planning() {
        let (mut ctx, _) = context(16, "E");
        let missing = ctx.alloc_xreg(RegClass::GPR(16));
        let known = value(&mut ctx, TypeId::I16);
        for (args, results) in [(vec![missing], vec![]), (vec![known], vec![missing])] {
            let error = ctx.call_request(&args, &results).unwrap_err();
            assert!(error.to_string().contains("缺少类型描述"), "{error}");
        }
        ctx.type_store = None;
        assert!(
            ctx.call_request(&[], &[])
                .unwrap_err()
                .to_string()
                .contains("缺少目标类型布局")
        );
    }

    #[test]
    fn parameter_attributes_keep_their_argument_indices() {
        let (mut ctx, _) = context(32, "e");
        let address = value(&mut ctx, TypeId::PTR);
        let narrow = value(&mut ctx, TypeId::I16);
        ctx.current_param_attrs = vec![
            forge_ir::ParamAttributes {
                sret: Some(TypeId::I32),
                align: 4,
                ..Default::default()
            },
            forge_ir::ParamAttributes {
                signext: true,
                inreg: true,
                ..Default::default()
            },
        ];
        let request = ctx.call_request(&[address, narrow], &[]).unwrap();
        assert!(request.attrs[0].sret);
        assert!(!request.attrs[1].sret);
        assert!(request.attrs[1].signext && request.attrs[1].inreg);
        assert_eq!(request.attrs[0].align, Some(4));
        assert!(
            ctx.call_request(&[address], &[])
                .unwrap_err()
                .to_string()
                .contains("属性超出")
        );
    }

    #[test]
    fn invalid_and_scalable_byval_layouts_are_not_scalar_fallbacks() {
        let (mut ctx, types) = context(32, "e");
        let huge = types.array_ty(TypeId::I64, u64::MAX);
        let scalable = types.borrow_mut().scalable_vector_ty(TypeId::I16, 4);
        ctx.type_store = Some(types.borrow());
        let pointer = value(&mut ctx, TypeId::PTR);
        for ty in [huge, scalable, TypeId::new(u32::MAX)] {
            ctx.current_param_attrs = vec![forge_ir::ParamAttributes {
                byval: Some(ty),
                ..Default::default()
            }];
            let error = ctx.call_request(&[pointer], &[]).unwrap_err();
            if ty == scalable {
                assert_eq!(error.gap_id().as_deref(), Some("ABI_SCALABLE_CALL"));
            } else {
                assert_eq!(
                    error.gap_id(),
                    None,
                    "无效布局不能成为能力缺口：{ty:?}: {error}"
                );
            }
        }
        ctx.current_param_attrs[0].byval = Some(TypeId::I16);
        let scalar = value(&mut ctx, TypeId::I32);
        let error = ctx.call_request(&[scalar], &[]).unwrap_err();
        assert!(
            error.to_string().contains("byval 实参必须是地址"),
            "{error}"
        );
        assert!(matches!(error, IrError::Internal(_)), "{error}");
        assert_eq!(error.gap_id(), None);
    }
}
