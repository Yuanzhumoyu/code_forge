//! 参数计划的双向物化。所有偏移属于目标对象，指针与整数载体不共用宿主宽度。
use super::*;
use crate::abi::params::{Boundary, Parameter, Passing, Piece};

/// 逻辑实参是对象位置；metadata 与地址一起经过展开、虚调用和 FnAbi 打包。
#[derive(Clone, Copy)]
pub(super) struct Argument {
    pub address: Value,
    pub metadata: Option<Value>,
}

impl Argument {
    pub fn sized(address: Value) -> Self {
        Self {
            address,
            metadata: None,
        }
    }
}

/// 一个 ABI 载体是否是单寄存器标量（整数/浮点/bool/指针），且能直接 load/store。
///
/// 聚合、数组与向量必须走字节复制（宽度/布局不等于单个标量寄存器）；
/// 标量载体的直接访存与按 `count` 字节复制在位级等价，且不引入运行时调用。
fn scalar_register_piece(types: &TypeContext, ty: TypeId) -> bool {
    !types.is_vector(ty) && (types.is_int(ty) || types.is_float(ty) || types.is_ptr(ty))
}

/// 普通 MIR 调用和编译器合成调用共用的物理边界，属性与实参使用同一索引。
pub(super) struct PreparedCall {
    pub args: Vec<Value>,
    pub attrs: Vec<ParamAttributes>,
    pub returns: Vec<TypeId>,
    pub site: CallSite,
}

pub(super) fn argument_places<'tcx>(tcx: TyCtxt<'tcx>, body: &Body<'tcx>) -> Vec<mir::Place<'tcx>> {
    body.args_iter()
        .flat_map(|local| {
            let place = mir::Place::from(local);
            if Some(local) == body.spread_arg {
                let ty::TyKind::Tuple(fields) = body.local_decls[local].ty.kind() else {
                    unreachable!("rustc spread_arg must be a tuple");
                };
                fields
                    .iter()
                    .enumerate()
                    .map(|(i, ty)| {
                        place.project_deeper(
                            &[mir::ProjectionElem::Field(FieldIdx::from_usize(i), ty)],
                            tcx,
                        )
                    })
                    .collect::<Vec<_>>()
            } else {
                vec![place]
            }
        })
        .collect()
}

pub(super) fn signature(boundary: &Boundary) -> FunctionSignature {
    let mut params = Vec::new();
    if let Passing::Indirect { pointer, .. } = boundary.result.passing {
        params.push((pointer, "sret"));
    }
    params.extend(
        boundary
            .params
            .iter()
            .flat_map(|p| p.slots())
            .map(|(ty, _)| (ty, "arg")),
    );
    let returns = boundary.result.returns();
    FunctionSignature::new(&params, &returns).with_calling_convention(boundary.convention.clone())
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// 普通调用与 SIMD 内建共用对象位置，常量按完整表示物化，不能只保留首个标量。
    pub(super) fn operand_argument(
        &mut self,
        operand: &Operand<'tcx>,
    ) -> Result<Argument, ForgeError> {
        let (address, metadata) = match operand {
            Operand::Move(place) | Operand::Copy(place) => self.project_place(place)?,
            _ => {
                let ty = operand.ty(&self.body.local_decls, self.tcx);
                let address = self.operand_temp(ty)?;
                self.store_operand(address, operand)?;
                (address, None)
            }
        };
        Ok(Argument { address, metadata })
    }

    pub(super) fn append_caller_location(
        &mut self,
        instance: &Instance<'tcx>,
        info: mir::SourceInfo,
        logical: &mut Vec<Argument>,
    ) -> Result<(), ForgeError> {
        if instance.def.requires_caller_location(self.tcx) {
            let location = self.caller_location(info)?;
            let ty = self.tcx.caller_location_ty();
            let addr = self.operand_temp(ty)?;
            self.builder.store(location, addr);
            logical.push(Argument::sized(addr));
        }
        Ok(())
    }

    pub(super) fn prepare_call(
        &mut self,
        boundary: &Boundary,
        logical: &[Argument],
        result: Option<Value>,
    ) -> Result<PreparedCall, ForgeError> {
        if logical.len() != boundary.params.len() {
            return Err(ForgeError::Message(format!(
                "call MIR/FnAbi logical argument count mismatch: {} versus {}",
                logical.len(),
                boundary.params.len(),
            )));
        }
        let sret = matches!(boundary.result.passing, Passing::Indirect { .. });
        let mut args = Vec::new();
        let mut attrs = Vec::new();
        if sret {
            let addr = result
                .ok_or_else(|| ForgeError::Message("indirect result requires storage".into()))?;
            if self.builder.value_type(addr) != Some(boundary.result.slots()[0].0) {
                return Err(ForgeError::Message(
                    "result storage address space does not match FnAbi".into(),
                ));
            }
            args.push(addr);
            attrs.push(boundary.result.sret_attributes(self.builder.type_ctx())?);
        }
        for (argument, plan) in logical.iter().zip(&boundary.params) {
            args.extend(self.pack_parameter(*argument, plan)?);
            attrs.extend(plan.slots().into_iter().map(|(_, attrs)| attrs));
        }
        let returns = boundary.result.returns();
        let signature = boundary.variadic_fixed.map(|count| {
            let mut params = if sret {
                vec![boundary.result.slots()[0].0]
            } else {
                vec![]
            };
            params.extend(
                boundary.params[..count]
                    .iter()
                    .flat_map(|p| p.slots())
                    .map(|(ty, _)| ty),
            );
            CallSignature {
                params,
                variadic: true,
            }
        });
        let site = CallSite {
            convention: Some(boundary.convention.clone()),
            signature,
            ret_attrs: if sret {
                vec![]
            } else {
                boundary
                    .result
                    .slots()
                    .into_iter()
                    .map(|(_, attrs)| attrs)
                    .collect()
            },
            ..Default::default()
        };
        Ok(PreparedCall {
            args,
            attrs,
            returns,
            site,
        })
    }

    pub(super) fn virtual_receiver(
        &mut self,
        operand: &Operand<'tcx>,
    ) -> Result<(Value, Value), ForgeError> {
        let (Operand::Copy(place) | Operand::Move(place)) = operand else {
            return Err(ForgeError::Message(
                "virtual receiver requires a place".into(),
            ));
        };
        let mut ty = place.ty(&self.body.local_decls, self.tcx).ty;
        let (mut addr, metadata) = self.project_place(place)?;
        if !ty.is_sized(self.tcx, ty::TypingEnv::fully_monomorphized()) {
            // 按值 dyn receiver 是带 metadata 的对象地址，不是对象首字中的指针。
            return Ok((
                addr,
                metadata
                    .ok_or_else(|| ForgeError::Message("unsized receiver lacks vtable".into()))?,
            ));
        }
        let cx = crate::abi::MonoLayoutCx(self.tcx);
        loop {
            if let ty::TyKind::Pat(base, _) = ty.kind() {
                ty = *base;
                continue;
            }
            if ty.is_raw_ptr() || ty.is_ref() {
                break;
            }
            // DispatchFromDyn 包装沿唯一非 1-ZST 字段剥离，保留真实字段偏移。
            let layout = self.type_layout(ty)?;
            let (index, field) = layout.non_1zst_field(&cx).ok_or_else(|| {
                ForgeError::Message("virtual receiver has no unique pointer field".into())
            })?;
            addr = self.byte_offset(addr, layout.fields.offset(index.as_usize()).bytes());
            ty = field.ty;
        }
        let (data, metadata) = self.load_pointer(addr, ty)?;
        Ok((
            data,
            metadata.ok_or_else(|| ForgeError::Message("virtual receiver lacks vtable".into()))?,
        ))
    }

    pub(super) fn lower_inline_call(
        &mut self,
        func: &Operand<'tcx>,
        operands: &[Operand<'tcx>],
        destination: &mir::Place<'tcx>,
        info: mir::SourceInfo,
        block: Block,
    ) -> Result<bool, ForgeError> {
        let Operand::Constant(c) = func else {
            return Ok(false);
        };
        let fty = c.const_.ty();
        let ty::TyKind::FnDef(id, substs) = fty.kind() else {
            return Ok(false);
        };
        // LLVM 内建由实例种类识别；它们没有可查询的普通函数 ABI。
        // 必须消费完整 MIR 对象，再进入 Rust 内建或真实机器调用边界。
        if let Some(instance) = crate::abi::callee_instance(self.tcx, func)
            && let ty::InstanceKind::LlvmIntrinsic(_) = instance.def
        {
            let name = self.tcx.symbol_name(instance).name;
            self.lower_llvm_intrinsic(name, operands, destination)?;
            return Ok(true);
        }
        if let Some(intrinsic) = self.tcx.intrinsic(*id) {
            if self.tcx.sess.opts.unstable_opts.force_intrinsic_fallback
                && !intrinsic.must_be_overridden
            {
                return Ok(false);
            }
            if self.lower_simd_call(intrinsic.name.as_str(), operands, destination)? {
                return Ok(true);
            } else if intrinsic.name.as_str() == "transmute" {
                let [operand] = operands else {
                    return Err(ForgeError::Message("transmute requires one operand".into()));
                };
                let target = destination.ty(&self.body.local_decls, self.tcx).ty;
                let dst = self.place_addr(destination);
                self.transmute_operand(dst, operand, target)?;
            } else if intrinsic.name.as_str() == "black_box" {
                let [operand] = operands else {
                    return Err(ForgeError::Message("black_box requires one operand".into()));
                };
                self.lower_statement(&mir::Statement::new(
                    info,
                    mir::StatementKind::Assign(Box::new((
                        *destination,
                        Rvalue::Use(operand.clone(), mir::WithRetag::No),
                    ))),
                ))?;
            } else {
                let results = if intrinsic.name.as_str() == "caller_location" {
                    vec![self.caller_location(info)?]
                } else {
                    let Some(results) = self.lower_intrinsic(
                        intrinsic.name.as_str(),
                        operands,
                        substs,
                        fty,
                        block,
                    )?
                    else {
                        if !intrinsic.must_be_overridden {
                            // rustc的后备MIR拥有目标配置和完整实现，走普通FnAbi／对象调用。
                            // 必须覆盖的无函数体内建仍明确失败，不能链接一个虚假外部符号。
                            return Ok(false);
                        }
                        return Err(ForgeError::Message(format!(
                            "{}: unsupported intrinsic: {}",
                            self.fn_name, intrinsic.name
                        )));
                    };
                    results
                };
                match results.as_slice() {
                    [] => {}
                    [value] => self.store_place(destination, *value),
                    values => {
                        // 内联内建的多结果是 MIR 元组字段，不是 ABI 寄存器槽。
                        // CAS 的成功位等结果必须按目标布局写回，不能只保存首值。
                        let ty = destination.ty(&self.body.local_decls, self.tcx).ty;
                        let ty::TyKind::Tuple(fields) = ty.kind() else {
                            return Err(ForgeError::Message(
                                "multiple intrinsic results require a tuple destination".into(),
                            ));
                        };
                        if fields.len() != values.len() {
                            return Err(ForgeError::Message(
                                "intrinsic result count does not match tuple fields".into(),
                            ));
                        }
                        for (index, (ty, value)) in fields.iter().zip(values).enumerate() {
                            let field = destination.project_deeper(
                                &[mir::ProjectionElem::Field(FieldIdx::from_usize(index), ty)],
                                self.tcx,
                            );
                            self.store_place(&field, *value);
                        }
                    }
                }
            }
            return Ok(true);
        }
        Ok(self
            .tcx
            .is_lang_item(*id, rustc_attr_ir::lang_items::LangItem::DropGlue)
            && !substs_first_ty(&substs)
                .unwrap_or(self.tcx.types.unit)
                .needs_drop(self.tcx, ty::TypingEnv::fully_monomorphized()))
    }

    pub(super) fn read_abi_piece(
        &mut self,
        addr: Value,
        size: u64,
        piece: &Piece,
    ) -> Result<Value, ForgeError> {
        let types = self.builder.type_ctx().clone();
        let bytes = u64::from(types.size_bytes(piece.ty));
        let count = size.saturating_sub(piece.offset).min(bytes);
        let base = self.byte_offset(addr, piece.offset);
        // 完整覆盖的标量载体（整数/浮点/bool/指针）直接 load，不必先复制到
        // 临时槽再读——逐字节运行时会把每次标量 ABI 传递变成一次 memmove 调用。
        // 只有需要补零/截断（count < bytes）或聚合/向量载体时才走临时槽。
        if count == bytes && scalar_register_piece(&types, piece.ty) {
            return Ok(self.load_ty(base, piece.ty));
        }
        // 载体可比最后一片数据更宽，但不能从对象尾后读取 padding。临时载体
        // 显式补零，原对象按精确范围复制；大端时字节顺序同样自然保留。
        let temp = storage::allocate_object(
            &mut self.builder,
            bytes,
            u64::from(types.alignment(piece.ty)),
        )?;
        let zero = self.builder.const_int(0, TypeId::I8);
        for i in count..bytes {
            let at = self.byte_offset(temp, i);
            self.builder.store(zero, at);
        }
        self.copy_bytes(temp, base, count)?;
        // IR 为浮点访存保留 Fload/Fstore 操作码；只保留结果类型不足以选择寄存器堆。
        Ok(self.load_ty(temp, piece.ty))
    }

    pub(super) fn write_abi_piece(
        &mut self,
        addr: Value,
        size: u64,
        piece: &Piece,
        value: Value,
        allow_direct: bool,
    ) -> Result<(), ForgeError> {
        let types = self.builder.type_ctx().clone();
        let bytes = u64::from(types.size_bytes(piece.ty));
        let count = size.saturating_sub(piece.offset).min(bytes);
        if allow_direct && count == bytes && scalar_register_piece(&types, piece.ty) {
            let dst = self.byte_offset(addr, piece.offset);
            self.store_ty(value, dst, piece.ty);
            return Ok(());
        }
        let temp = storage::allocate_object(
            &mut self.builder,
            bytes,
            u64::from(types.alignment(piece.ty)),
        )?;
        self.store_ty(value, temp, piece.ty);
        let dst = self.byte_offset(addr, piece.offset);
        self.copy_bytes(dst, temp, count)?;
        Ok(())
    }

    pub(super) fn pack_parameter(
        &mut self,
        argument: Argument,
        plan: &Parameter,
    ) -> Result<Vec<Value>, ForgeError> {
        let addr = argument.address;
        if argument.metadata.is_some() && !matches!(plan.passing, Passing::UnsizedIndirect { .. }) {
            return Err(ForgeError::Message(
                "sized ABI argument received unsized metadata".into(),
            ));
        }
        match &plan.passing {
            Passing::Ignore => Ok(vec![]),
            Passing::Direct(parts) => parts
                .iter()
                .map(|p| self.read_abi_piece(addr, plan.size, p))
                .collect(),
            Passing::Cast {
                ty, parts, padding, ..
            } => {
                let is_aggregate = self.builder.type_ctx().borrow().is_aggregate(*ty);
                // 单载体直接读取完整值；只有聚合形状需要字段构造器，不能先发射
                // 一个永远不使用的向量 undef 再覆盖，否则 O0 仍会选择错误指令。
                let value = if is_aggregate {
                    let mut aggregate = self.builder.undef(*ty);
                    for (index, part) in parts.iter().enumerate() {
                        let value = self.read_abi_piece(addr, plan.size, part)?;
                        aggregate = self.builder.insert_value(aggregate, value, index as u32);
                    }
                    aggregate
                } else {
                    let [part] = parts.as_slice() else {
                        return Err(ForgeError::Message(
                            "ABI scalar cast requires exactly one carrier".into(),
                        ));
                    };
                    self.read_abi_piece(addr, plan.size, part)?
                };
                let mut values = (0..*padding)
                    .map(|_| self.builder.undef(TypeId::I32))
                    .collect::<Vec<_>>();
                values.push(value);
                Ok(values)
            }
            Passing::Indirect { align, pointer, .. } => {
                // 临时存储分配器交付默认地址空间；其他空间需要目标提供转换，
                // 不能仅按相同位宽 reinterpret 指针或丢弃 FnAbi 地址空间。
                if *pointer != TypeId::PTR {
                    return Err(ForgeError::Message(
                        "ABI copy requires storage in the declared pointer address space".into(),
                    ));
                }
                let temp = storage::allocate_object(&mut self.builder, plan.size, *align)?;
                self.copy_bytes(temp, addr, plan.size)?;
                Ok(vec![temp])
            }
            Passing::UnsizedIndirect { parts } => {
                let metadata = argument.metadata.ok_or_else(|| {
                    ForgeError::Message("unsized ABI argument lacks metadata".into())
                })?;
                if self.builder.value_type(addr) != Some(parts[0].ty)
                    || self.builder.value_type(metadata) != Some(parts[1].ty)
                {
                    return Err(ForgeError::Message(
                        "unsized ABI pointer carrier type mismatch".into(),
                    ));
                }
                Ok(vec![addr, metadata])
            }
        }
    }

    pub(super) fn receive_parameter(
        &mut self,
        addr: Value,
        plan: &Parameter,
        values: &[Value],
        allow_direct: bool,
    ) -> Result<(), ForgeError> {
        if values.len() != plan.slots().len() {
            return Err(ForgeError::Message(
                "ABI parameter carrier count mismatch".into(),
            ));
        }
        match &plan.passing {
            Passing::Ignore => {}
            Passing::Direct(parts) => {
                for (piece, value) in parts.iter().zip(values) {
                    self.write_abi_piece(addr, plan.size, piece, *value, allow_direct)?;
                }
            }
            Passing::Cast {
                ty, parts, padding, ..
            } => {
                let aggregate = values[*padding];
                let is_aggregate = self.builder.type_ctx().borrow().is_aggregate(*ty);
                for (index, part) in parts.iter().enumerate() {
                    let value = if is_aggregate {
                        self.builder.extract_value(aggregate, index as u32)
                    } else {
                        aggregate
                    };
                    self.write_abi_piece(addr, plan.size, part, value, allow_direct)?;
                }
            }
            Passing::Indirect { .. } => self.copy_bytes(addr, values[0], plan.size)?,
            Passing::UnsizedIndirect { parts } => {
                // 入口保存宽指针，不按不定长对象的静态前缀大小复制对象。
                for (part, value) in parts.iter().zip(values) {
                    let field = self.byte_offset(addr, part.offset);
                    self.builder.store(*value, field);
                }
            }
        }
        Ok(())
    }

    pub(super) fn caller_location(&mut self, info: mir::SourceInfo) -> Result<Value, ForgeError> {
        // rustc 处理 MIR 内联作用域；track_caller 链透传已有参数，否则物化真实 Location。
        let location =
            self.body
                .caller_location_span(info, self.caller_location.map(Ok), self.tcx, Err);
        match location {
            Ok(value) => Ok(value),
            Err(span) => match self.tcx.span_as_caller_location(span) {
                mir::ConstValue::Scalar(scalar) => self.scalar_pointer(scalar),
                value => Err(ForgeError::Message(format!(
                    "unexpected caller location constant: {value:?}"
                ))),
            },
        }
    }

    pub(super) fn expanded_call_arguments(
        &mut self,
        func: &Operand<'tcx>,
        operands: &[Operand<'tcx>],
    ) -> Result<Vec<Argument>, ForgeError> {
        let sig = crate::abi::params::callee_signature(
            self.tcx,
            func.ty(&self.body.local_decls, self.tcx),
        )?;
        let rust_call = sig.skip_binder().abi() == rustc_abi::ExternAbi::RustCall;
        let mut result = Vec::new();
        for (index, op) in operands.iter().enumerate() {
            let ty = op.ty(&self.body.local_decls, self.tcx);
            let Argument {
                address: addr,
                metadata,
            } = self.operand_argument(op)?;
            if rust_call && index + 1 == operands.len() {
                let ty::TyKind::Tuple(fields) = ty.kind() else {
                    return Err(ForgeError::Message(
                        "rust-call requires a trailing tuple".into(),
                    ));
                };
                let layout = self
                    .tcx
                    .layout_of(ty::PseudoCanonicalInput {
                        typing_env: ty::TypingEnv::fully_monomorphized(),
                        value: ty,
                    })
                    .map_err(|e| ForgeError::Message(format!("rust-call tuple layout: {e:?}")))?;
                for (field, _) in fields.iter().enumerate() {
                    let addr = self.byte_offset(addr, layout.fields.offset(field).bytes());
                    result.push(Argument::sized(addr));
                }
            } else {
                result.push(Argument {
                    address: addr,
                    metadata,
                });
            }
        }
        Ok(result)
    }
}
