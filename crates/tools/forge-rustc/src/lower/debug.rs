//! 采集 MIR 存储根与源码投影；类型身份来自单态化类型，不按显示名称推断。
use super::*;
use crate::dwarf::collection::{Primitive, Representation};
use crate::dwarf::instances::{
    FunctionDebug, FunctionSources, Projection, SourceDescription, SourceFragment, SourcePlace,
    SourceValue, SourceVariable, StorageView,
};
use crate::dwarf::scopes::{Declaration, InlineCall, InlineFunction, Scope, ScopeTree};
use crate::dwarf::values::{ConstantAddress, ConstantValue};
use rustc_middle::mir::VarDebugInfoContents;
use rustc_middle::mir::interpret::{GlobalAlloc, Scalar};

mod addresses;
mod signatures;
#[cfg(test)]
mod tests;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(super) fn debug_function(&mut self) -> Result<FunctionDebug, ForgeError> {
        let mut types: Vec<_> = self
            .body
            .local_decls
            .iter()
            .map(|declaration| declaration.ty)
            .collect();
        let mut drafts = Vec::with_capacity(types.len());
        let mut local_allocas: Vec<Option<code_forge::ir::Inst>> = Vec::with_capacity(types.len());
        for (local, _) in self.body.local_decls.iter_enumerated() {
            let (storage, alloca_inst) = match self.locals.get(&local) {
                None => (StorageView::Unavailable, None),
                Some(slot) => {
                    let inst_id = match self.builder.value_def(slot.addr) {
                        Some(code_forge::ir::ValueDef::Inst(id, _)) => id,
                        _ => {
                            return Err(ForgeError::Message(
                                "debug storage root is not an allocated object".into(),
                            ));
                        }
                    };
                    let object = inst_id.index();
                    if slot.indirect_layout.is_some() {
                        (
                            StorageView::Indirect {
                                object,
                                storage: slot.storage_layout.clone(),
                            },
                            Some(inst_id),
                        )
                    } else {
                        (
                            StorageView::Direct {
                                object,
                                offset: 0,
                                storage: slot.storage_layout.clone(),
                            },
                            Some(inst_id),
                        )
                    }
                }
            };
            drafts.push(storage);
            local_allocas.push(alloca_inst);
        }
        let body = self.body;
        let addresses = addresses::SourceAddresses::collect(body);
        let mut sources: Vec<SourceVariable> = Vec::with_capacity(body.var_debug_info.len());
        // rustc没有给VarDebugInfo全局变量编号；名字、scope和span可以完全相同，
        // 例如内联／宏展开产生的多个合法whole记录。仅复合片段需要按声明组装，
        // 每个whole记录保留独立来源，不能用显示身份拒绝或覆盖存储。
        let mut identities = HashMap::new();
        for variable in &body.var_debug_info {
            let value = match &variable.value {
                VarDebugInfoContents::Place(place) => {
                    if let Some(borrowed) = addresses.get(place.local, variable.source_info.scope)
                        && (place.projection.is_empty() || place.is_indirect_first_projection())
                    {
                        let mut borrowed = self.debug_place(borrowed, &mut types, &mut drafts)?;
                        if place.projection.is_empty() {
                            SourceValue::Address {
                                root: place.local.index(),
                                place: borrowed,
                            }
                        } else {
                            let projected = self.debug_place(*place, &mut types, &mut drafts)?;
                            borrowed
                                .projections
                                .extend(projected.projections.into_iter().skip(1));
                            SourceValue::Place {
                                root: borrowed.root,
                                projections: borrowed.projections,
                            }
                        }
                    } else {
                        let place = self.debug_place(*place, &mut types, &mut drafts)?;
                        SourceValue::Place {
                            root: place.root,
                            projections: place.projections,
                        }
                    }
                }
                VarDebugInfoContents::Const(constant) => {
                    let root = types.len();
                    types.push(constant.const_.ty());
                    drafts.push(StorageView::Unavailable);
                    SourceValue::Constant {
                        root,
                        value: self.debug_constant(constant.const_)?,
                    }
                }
            };
            let location = crate::source_location::from_span(self.tcx, variable.source_info.span)
                .unwrap_or_default();
            let identity = (
                variable.name,
                variable.source_info.scope,
                variable.source_info.span,
                variable.argument_index,
            );
            if let Some(fragment) = &variable.composite {
                let fields = fragment
                    .projection
                    .iter()
                    .map(|element| match element {
                        mir::ProjectionElem::Field(field, _) => Ok(field.index()),
                        _ => Err(ForgeError::Message(
                            "MIR source fragment contains a non-field projection".into(),
                        )),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if let Some(&index) = identities.get(&identity) {
                    let source: &mut SourceVariable = &mut sources[index];
                    let SourceDescription::Composite { root, fragments } = &mut source.description
                    else {
                        return Err(ForgeError::Message(
                            "MIR source identity mixes whole and fragmented values".into(),
                        ));
                    };
                    if types[*root] != fragment.ty {
                        return Err(ForgeError::Message(
                            "MIR fragments disagree on their full source type".into(),
                        ));
                    }
                    fragments.push(SourceFragment { fields, value });
                    continue;
                }
                let root = types.len();
                types.push(fragment.ty);
                drafts.push(StorageView::Unavailable);
                identities.insert(identity, sources.len());
                sources.push(SourceVariable {
                    name: variable.name.to_string(),
                    argument_index: variable.argument_index,
                    scope: variable.source_info.scope.index(),
                    declaration: Declaration {
                        file: location.file.map(|file| file.to_string()),
                        line: location.line,
                        column: location.column,
                    },
                    description: SourceDescription::Composite {
                        root,
                        fragments: vec![SourceFragment { fields, value }],
                    },
                });
            } else {
                sources.push(SourceVariable {
                    name: variable.name.to_string(),
                    argument_index: variable.argument_index,
                    scope: variable.source_info.scope.index(),
                    declaration: Declaration {
                        file: location.file.map(|file| file.to_string()),
                        line: location.line,
                        column: location.column,
                    },
                    description: SourceDescription::Whole(value),
                });
            }
        }
        let mut signature_roots = signatures::TypeRoots::new(&mut types);
        // 完整调试信息下，标记被源码变量引用的局部 Alloca 为有副作用，
        // 阻止 O2 的 mem2reg/dead_store/dead_code 消除它们导致栈帧位置丢失。
        mark_debug_allocas(&mut self.builder, &local_allocas, &sources);
        let signature =
            signature_roots.body_signature(body, self.own_boundary.variadic_fixed.is_some())?;
        let (scopes, origins) =
            collect_scopes(self.tcx, body, self.instance, &mut signature_roots)?;
        let mut collection = crate::dwarf::collection::collect_types(self.tcx, &types)
            .map_err(ForgeError::Message)?;
        // 从实际类型快照输出结构布局；追踪只消费入口配置，不改变采集或发射结果。
        if crate::trace::trace_enabled("DW", self.compilation.traces()) {
            for node in &collection.nodes {
                if let crate::dwarf::collection::Shape::Aggregate {
                    fields,
                    union,
                    tail_field,
                    ..
                } = &node.shape
                {
                    eprintln!(
                        "[dw-struct] {} bytes={} align={} sized={} union={} tail={tail_field:?} fields={fields:?}",
                        node.name, node.layout.bytes, node.layout.align, node.layout.sized, union
                    );
                }
            }
        }
        let signature = signature.resolve(&collection)?;
        let origins = origins
            .into_iter()
            .map(|origin| {
                Ok(InlineFunction {
                    symbol: origin.symbol,
                    name: origin.name,
                    declaration: origin.declaration,
                    signature: origin.signature.resolve(&collection)?,
                })
            })
            .collect::<Result<Vec<_>, ForgeError>>()?;
        let scopes = ScopeTree::new(scopes, origins).map_err(ForgeError::Message)?;
        // 签名扩展类型图，不制造存储根；源码变量仍按原有根序解析。
        collection.roots.truncate(drafts.len());
        let mut spaces = std::collections::BTreeSet::new();
        for node in &collection.nodes {
            if let crate::dwarf::collection::Representation::Pair { second, .. } =
                &node.layout.representation
                && let crate::dwarf::collection::Primitive::Pointer { address_space } =
                    second.primitive
            {
                spaces.insert(address_space);
            }
        }
        let contracts = spaces
            .into_iter()
            .map(|space| {
                crate::dwarf::runtime_layout::runtime_layout_contract(
                    self.tcx,
                    rustc_abi::Primitive::Pointer(rustc_abi::AddressSpace(space)),
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(ForgeError::Message)?;
        FunctionDebug::new(self.sym_name.clone(), collection, drafts, signature)
            .and_then(|function| {
                function.publish_sources(FunctionSources {
                    storage_space: self.tcx.data_layout.default_address_space.0,
                    scopes,
                    variables: sources,
                    contracts,
                })
            })
            .map_err(ForgeError::Message)
    }

    fn debug_place(
        &self,
        place: mir::Place<'tcx>,
        types: &mut Vec<ty::Ty<'tcx>>,
        storage: &mut Vec<StorageView>,
    ) -> Result<SourcePlace, ForgeError> {
        let mut projected = mir::PlaceTy::from_ty(self.body.local_decls[place.local].ty);
        let mut projections = Vec::with_capacity(place.projection.len());
        for element in place.projection.iter() {
            let next = projected.projection_ty(self.tcx, element);
            let projection = match element {
                mir::ProjectionElem::Deref => Projection::Dereference,
                mir::ProjectionElem::Field(field, _) => Projection::Field(field.index()),
                mir::ProjectionElem::Index(local) => Projection::Index {
                    root: local.index(),
                },
                mir::ProjectionElem::ConstantIndex {
                    offset,
                    from_end,
                    min_length,
                } => Projection::ConstantIndex {
                    offset,
                    from_end,
                    min_length,
                },
                mir::ProjectionElem::Downcast(_, variant) => {
                    Projection::Downcast(variant.index() as u32)
                }
                mir::ProjectionElem::Subslice { from, to, from_end } => {
                    let result_root = types.len();
                    types.push(next.ty);
                    storage.push(StorageView::Unavailable);
                    Projection::Subslice {
                        from,
                        to,
                        from_end,
                        result_root,
                    }
                }
                mir::ProjectionElem::OpaqueCast(_) | mir::ProjectionElem::UnwrapUnsafeBinder(_) => {
                    let result_root = types.len();
                    types.push(next.ty);
                    storage.push(StorageView::Unavailable);
                    Projection::Reinterpret { result_root }
                }
                mir::ProjectionElem::PhantomDeref => {
                    return Err(ForgeError::Message(
                        "symbolic phantom dereference has no concrete debug storage contract"
                            .into(),
                    ));
                }
            };
            projections.push(projection);
            projected = next;
        }
        Ok(SourcePlace {
            root: place.local.index(),
            projections,
        })
    }

    fn debug_constant(&mut self, constant: mir::Const<'tcx>) -> Result<ConstantValue, ForgeError> {
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: constant.ty(),
            })
            .map_err(|error| ForgeError::Message(format!("debug constant layout: {error:?}")))?;
        let storage = crate::dwarf::collection::storage_layout(self.tcx, layout);
        let size = layout.size.bytes();
        let value = match self.eval_constant(constant)? {
            mir::ConstValue::ZeroSized => ConstantValue::Immediate {
                bytes: Vec::new(),
                addresses: Vec::new(),
            },
            mir::ConstValue::Scalar(Scalar::Int(value)) => ConstantValue::Immediate {
                bytes: integer_bytes(
                    value.to_bits(value.size()),
                    value.size().bytes(),
                    self.tcx.data_layout.endian,
                )?,
                addresses: Vec::new(),
            },
            mir::ConstValue::Scalar(Scalar::Ptr(pointer, width)) => {
                let Representation::Scalar(carrier) = storage.representation else {
                    return Err(ForgeError::Message(
                        "debug scalar pointer lacks its actual carrier".into(),
                    ));
                };
                let Primitive::Pointer { address_space } = carrier.primitive else {
                    return Err(ForgeError::Message(
                        "debug scalar provenance is not represented by a pointer carrier".into(),
                    ));
                };
                if carrier.bytes != u64::from(width.get()) {
                    return Err(ForgeError::Message(
                        "debug pointer provenance width differs from its carrier".into(),
                    ));
                }
                let (provenance, offset) = pointer.prov_and_relative_offset();
                let address = ConstantAddress {
                    offset: 0,
                    bytes: debug_pointer_width(carrier.bytes)?,
                    address_space,
                    symbol: self.func_refs.debug_data_symbol(provenance.alloc_id()),
                    addend: pointer_addend(offset.bytes(), carrier.bytes)?,
                };
                ConstantValue::Immediate {
                    bytes: vec![0; usize::from(address.bytes)],
                    addresses: vec![address],
                }
            }
            mir::ConstValue::Slice { alloc_id, meta } => {
                let Representation::Pair {
                    first,
                    second,
                    second_offset,
                } = storage.representation
                else {
                    return Err(ForgeError::Message(
                        "debug slice constant lacks its actual pair representation".into(),
                    ));
                };
                let Primitive::Pointer { address_space } = first.primitive else {
                    return Err(ForgeError::Message(
                        "debug slice constant data carrier is not a pointer".into(),
                    ));
                };
                if !matches!(second.primitive, Primitive::Integer { signed: false }) {
                    return Err(ForgeError::Message(
                        "debug slice constant metadata is not an unsigned count".into(),
                    ));
                }
                let mut bytes = vec![
                    0;
                    usize::try_from(size).map_err(|_| ForgeError::Message(
                        "debug slice descriptor exceeds host buffer capacity".into()
                    ))?
                ];
                let metadata =
                    integer_bytes(u128::from(meta), second.bytes, self.tcx.data_layout.endian)?;
                let start = usize::try_from(second_offset).map_err(|_| {
                    ForgeError::Message("debug metadata offset exceeds host buffer capacity".into())
                })?;
                let end = start
                    .checked_add(metadata.len())
                    .ok_or_else(|| ForgeError::Message("debug metadata extent overflows".into()))?;
                bytes
                    .get_mut(start..end)
                    .ok_or_else(|| {
                        ForgeError::Message("debug metadata exceeds its descriptor".into())
                    })?
                    .copy_from_slice(&metadata);
                ConstantValue::Immediate {
                    bytes,
                    addresses: vec![ConstantAddress {
                        offset: 0,
                        bytes: debug_pointer_width(first.bytes)?,
                        address_space,
                        symbol: self.func_refs.debug_data_symbol(alloc_id),
                        addend: 0,
                    }],
                }
            }
            mir::ConstValue::Indirect { alloc_id, offset } => {
                let GlobalAlloc::Memory(allocation) = self.tcx.global_alloc(alloc_id) else {
                    return Err(ForgeError::Message(
                        "indirect debug constant is not a memory allocation".into(),
                    ));
                };
                if offset
                    .bytes()
                    .checked_add(size)
                    .is_none_or(|end| end > allocation.0.size().bytes())
                {
                    return Err(ForgeError::Message(
                        "debug constant view exceeds its original allocation".into(),
                    ));
                }
                ConstantValue::Allocation {
                    symbol: self.func_refs.debug_data_symbol(alloc_id),
                    offset: i64::try_from(offset.bytes()).map_err(|_| {
                        ForgeError::Message(
                            "debug allocation offset exceeds relocation capacity".into(),
                        )
                    })?,
                    bytes: size,
                    address_space: self.tcx.data_layout.default_address_space.0,
                }
            }
        };
        value.validate(size).map_err(ForgeError::Message)?;
        Ok(value)
    }
}

fn declaration(tcx: TyCtxt<'_>, span: rustc_span::Span) -> Declaration {
    let location = crate::source_location::from_span(tcx, span).unwrap_or_default();
    Declaration {
        file: location.file.map(|file| file.to_string()),
        line: location.line,
        column: location.column,
    }
}

fn collect_scopes<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mir::Body<'tcx>,
    instance: Instance<'tcx>,
    roots: &mut signatures::TypeRoots<'_, 'tcx>,
) -> Result<(Vec<Scope>, Vec<signatures::InlineDraft>), ForgeError> {
    let mut instances = HashMap::new();
    let mut functions = Vec::new();
    let mut scopes = Vec::with_capacity(body.source_scopes.len());
    for source in &body.source_scopes {
        let inlined = if let Some((callee, callsite)) = source.inlined {
            let callee = instance.instantiate_mir_and_normalize_erasing_regions(
                tcx,
                ty::TypingEnv::fully_monomorphized(),
                ty::EarlyBinder::bind(tcx, callee),
            );
            let function = if let Some(&id) = instances.get(&callee) {
                id
            } else {
                let id = functions.len();
                functions.push(signatures::InlineDraft {
                    symbol: tcx.symbol_name(callee).name.to_string(),
                    name: callee.to_string(),
                    declaration: declaration(tcx, tcx.def_span(callee.def_id())),
                    signature: roots.instance_signature(tcx, callee)?,
                });
                instances.insert(callee, id);
                id
            };
            Some(InlineCall {
                function,
                callsite: declaration(tcx, callsite),
            })
        } else {
            None
        };
        scopes.push(Scope {
            parent: source.parent_scope.map(|parent| parent.index()),
            declaration: declaration(tcx, source.span),
            inlined,
        });
    }
    Ok((scopes, functions))
}

fn integer_bytes(bits: u128, bytes: u64, endian: rustc_abi::Endian) -> Result<Vec<u8>, ForgeError> {
    if bytes > 16 || (bytes < 16 && bits >> (bytes * 8) != 0) {
        return Err(ForgeError::Message(
            "debug integer value exceeds its target carrier".into(),
        ));
    }
    Ok((0..bytes)
        .map(|offset| {
            let shift = match endian {
                rustc_abi::Endian::Little => offset,
                rustc_abi::Endian::Big => bytes - offset - 1,
            };
            (bits >> (shift * 8)) as u8
        })
        .collect())
}

fn debug_pointer_width(bytes: u64) -> Result<u8, ForgeError> {
    u8::try_from(bytes)
        .ok()
        .filter(|width| *width > 0 && *width <= 8)
        .ok_or_else(|| {
            ForgeError::Message("debug pointer exceeds the object relocation carrier".into())
        })
}

fn pointer_addend(offset: u64, bytes: u64) -> Result<i64, ForgeError> {
    let width = debug_pointer_width(bytes)?;
    let shift = 64 - u32::from(width) * 8;
    if shift != 0 && offset >> (64 - shift) != 0 {
        return Err(ForgeError::Message(
            "debug pointer offset exceeds its carrier".into(),
        ));
    }
    Ok(((offset << shift) as i64) >> shift)
}

/// 遍历 `var_debug_info` 产生的源码变量，将其引用的局部 `Alloca` 标记为 `SIDE_EFFECT`，
/// 防止 O2 优化（`mem2reg` / `dead_store` / `dead_code`）删除被 DWARF 位置引用的栈槽。
fn mark_debug_allocas(
    builder: &mut code_forge::ir::FunctionBuilder,
    local_allocas: &[Option<code_forge::ir::Inst>],
    sources: &[SourceVariable],
) {
    let mut mark_root = |root: usize| {
        if let Some(Some(inst)) = local_allocas.get(root) {
            builder.add_inst_flags(*inst, code_forge::ir::InstFlags::SIDE_EFFECT);
        }
    };
    let mut mark_value = |value: &SourceValue| match value {
        SourceValue::Place { root, projections } => {
            mark_root(*root);
            for projection in projections {
                if let Projection::Index { root } = projection {
                    mark_root(*root);
                }
            }
        }
        SourceValue::Address { root, place } => {
            mark_root(*root);
            mark_root(place.root);
            for projection in &place.projections {
                if let Projection::Index { root } = projection {
                    mark_root(*root);
                }
            }
        }
        SourceValue::Constant { .. } => {}
    };
    for source in sources {
        match &source.description {
            SourceDescription::Whole(value) => mark_value(value),
            SourceDescription::Composite { fragments, .. } => {
                for fragment in fragments {
                    mark_value(&fragment.value);
                }
            }
        }
    }
}
