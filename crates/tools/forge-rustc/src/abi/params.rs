//! 函数边界参数的唯一投影：PassMode 决定载体，布局决定字节偏移。
//! MIR 的 rust-call 元组展开先于此层；参数数量不匹配必须报错，不能补零。
use super::*;
use crate::types::{primitive, scalar_or_vector};
use rustc_abi::{BackendRepr, Reg, RegKind};
use rustc_middle::ty::layout::LayoutOf;
use rustc_target::callconv::{
    ArgAbi, ArgAttribute, ArgAttributes, ArgExtension, CastTarget, IndirectMode,
};

#[derive(Clone)]
pub(crate) struct Piece {
    pub offset: u64,
    pub ty: TypeId,
    pub attrs: ParamAttributes,
}

#[derive(Clone)]
pub(crate) enum Passing {
    Ignore,
    Direct(Vec<Piece>),
    /// 一个 coercion 聚合形参；字段偏移属于源对象，padding 是额外 ABI 槽。
    Cast {
        ty: TypeId,
        parts: Vec<Piece>,
        padding: usize,
        attrs: ParamAttributes,
    },
    /// 按引用传递的是调用方副本；OnStack 使用 IR byval 保留整组栈参数。
    Indirect {
        align: u64,
        pointer: TypeId,
        attrs: ParamAttributes,
    },
    /// 不定长对象按地址和 metadata 传递；片段偏移属于宽指针的存储布局。
    UnsizedIndirect {
        parts: [Piece; 2],
    },
}

#[derive(Clone)]
pub(crate) struct Parameter {
    pub size: u64,
    pub passing: Passing,
}

pub(crate) struct Boundary {
    pub params: Vec<Parameter>,
    pub result: Parameter,
    pub convention: CallConvId,
    pub variadic_fixed: Option<usize>,
}

impl Parameter {
    pub fn slots(&self) -> Vec<(TypeId, ParamAttributes)> {
        match &self.passing {
            Passing::Ignore => vec![],
            Passing::Direct(parts) => parts.iter().map(|p| (p.ty, p.attrs.clone())).collect(),
            Passing::Cast {
                ty, padding, attrs, ..
            } => {
                let mut slots = vec![(TypeId::I32, ParamAttributes::default()); *padding];
                slots.push((*ty, attrs.clone()));
                slots
            }
            Passing::Indirect { pointer, attrs, .. } => vec![(*pointer, attrs.clone())],
            Passing::UnsizedIndirect { parts } => {
                parts.iter().map(|p| (p.ty, p.attrs.clone())).collect()
            }
        }
    }

    pub fn returns(&self) -> Vec<TypeId> {
        match &self.passing {
            Passing::Direct(parts) => parts.iter().map(|p| p.ty).collect(),
            Passing::Cast { ty, .. } => vec![*ty],
            Passing::Ignore | Passing::Indirect { .. } | Passing::UnsizedIndirect { .. } => vec![],
        }
    }

    /// 隐藏结果指针的声明来自同一个FnAbi投影；定义与调用都保留其ABI属性。
    /// MIR只负责提供存储地址，不能重新按返回类型布局构造声明并覆盖InReg等信息。
    pub fn sret_attributes(
        &self,
        types: &TypeContext,
    ) -> Result<ParamAttributes, crate::error::ForgeError> {
        let Passing::Indirect { align, attrs, .. } = &self.passing else {
            return Err(crate::error::ForgeError::Message(
                "sret declaration requires an indirect result".into(),
            ));
        };
        let mut attrs = attrs.clone();
        attrs.sret = Some(types.array_ty(TypeId::I8, self.size));
        attrs.align = u32::try_from(*align).map_err(|_| {
            crate::error::ForgeError::Message("sret alignment exceeds IR attribute range".into())
        })?;
        Ok(attrs)
    }
}

fn attributes(attrs: &ArgAttributes) -> ParamAttributes {
    // 保留 ABI 声明；入口、调用和返回的共享分类器要求约定明确解释 InReg。
    // pointee_size > 0 即 rustc 的 dereferenceable 保证（入口可安全解引用该大小）。
    let mut extra = Vec::new();
    if attrs.pointee_size.bytes() > 0 {
        extra.push("dereferenceable".into());
    }
    ParamAttributes {
        inreg: attrs.contains(ArgAttribute::InReg),
        noalias: attrs.contains(ArgAttribute::NoAlias),
        readonly: attrs.contains(ArgAttribute::ReadOnly),
        nonnull: attrs.contains(ArgAttribute::NonNull),
        noundef: attrs.contains(ArgAttribute::NoUndef),
        signext: attrs.arg_ext == ArgExtension::Sext,
        zeroext: attrs.arg_ext == ArgExtension::Zext,
        extra,
        ..Default::default()
    }
}

fn register(types: &TypeContext, reg: Reg) -> Result<TypeId, crate::error::ForgeError> {
    Ok(match reg.kind {
        RegKind::Integer => types.int_ty(u32::try_from(reg.size.bits()).map_err(|_| {
            crate::error::ForgeError::Message(
                "ABI integer register width exceeds IR representation".into(),
            )
        })?),
        RegKind::Float => {
            let bits = u16::try_from(reg.size.bits()).map_err(|_| {
                crate::error::ForgeError::Message(
                    "ABI float register width exceeds IR representation".into(),
                )
            })?;
            let format = FloatFmt::ieee_for_bits(bits).ok_or_else(|| {
                crate::error::ForgeError::Message(format!(
                    "ABI float register {reg:?} has no IEEE IR encoding"
                ))
            })?;
            types.float_ty_fmt(format)
        }
        RegKind::PpcF128 => {
            return Err(crate::error::ForgeError::Message(
                "ABI double-double float register requires a multi-component IR format".into(),
            ));
        }
        RegKind::Vector { hint_vector_elem } => {
            // 寄存器描述给出总字节数，元素可能是目标地址空间中的指针。
            // 保留元素类型，不把同宽的向量统一成 i8；lane 数不依赖宿主、端序或元素对齐。
            let elem = primitive(types, hint_vector_elem)?;
            let elem_bytes = u64::from(types.layout(elem)?.size);
            let bytes = reg.size.bytes();
            // IR 布局用 u32 表示整向量位宽。只检查 lane 数会放过超宽的多字节元素。
            if bytes == 0 || bytes > u64::from(u32::MAX / 8) || !bytes.is_multiple_of(elem_bytes) {
                return Err(crate::error::ForgeError::Message(format!(
                    "ABI vector register {reg:?} cannot hold a representable whole number of lanes"
                )));
            }
            types.vector_ty(elem, (bytes / elem_bytes) as u32)
        }
    })
}

fn cast_passing(
    cast: &CastTarget,
    padding: usize,
    types: &TypeContext,
) -> Result<Passing, crate::error::ForgeError> {
    use crate::error::ForgeError;
    let unit_bytes = cast.rest.unit.size.bytes();
    let total = cast.rest.total.bytes();
    if unit_bytes == 0
        || (!total.is_multiple_of(unit_bytes) && cast.rest.unit.kind != RegKind::Integer)
    {
        return Err(ForgeError::Message("invalid ABI cast uniform unit".into()));
    }
    let count = total.div_ceil(unit_bytes);
    let count = usize::try_from(count)
        .map_err(|_| ForgeError::Message("ABI cast has too many elements".into()))?;
    let unit = register(types, cast.rest.unit)?;
    let mut attrs = attributes(&cast.attrs);
    attrs.consecutive = cast.rest.is_consecutive;
    if let Some(offset) = cast.rest_offset
        && (cast.prefix.len() != 1
            || count != 1
            || total != unit_bytes
            || offset.bytes() < cast.prefix[0].size.bytes())
    {
        return Err(ForgeError::Message("invalid ABI cast offset pair".into()));
    }
    // 与 rustc LLVM 的 coercion 形状一致；i128 consecutive 必须保留数组边界。
    if cast.prefix.is_empty()
        && count == 1
        && (!cast.rest.is_consecutive || cast.rest.unit != Reg::i128())
    {
        return Ok(Passing::Cast {
            ty: unit,
            parts: vec![Piece {
                offset: 0,
                ty: unit,
                attrs: ParamAttributes::default(),
            }],
            padding,
            attrs,
        });
    }
    let mut fields = cast
        .prefix
        .iter()
        .map(|r| register(types, *r))
        .collect::<Result<Vec<_>, _>>()?;
    fields.extend(std::iter::repeat_n(unit, count));
    let ty = if cast.prefix.is_empty() {
        types.array_ty(unit, count as u64)
    } else {
        types.borrow_mut().struct_anon(fields.clone(), false)
    };
    let parts = fields
        .into_iter()
        .enumerate()
        .map(|(index, field)| {
            let offset = if index == 1
                && let Some(offset) = cast.rest_offset
            {
                offset.bytes()
            } else if cast.prefix.is_empty() {
                index as u64 * unit_bytes
            } else {
                u64::from(
                    types
                        .borrow()
                        .field_offset(ty, index as u32)
                        .expect("cast struct field"),
                )
            };
            Piece {
                offset,
                ty: field,
                attrs: ParamAttributes::default(),
            }
        })
        .collect();
    Ok(Passing::Cast {
        ty,
        parts,
        padding,
        attrs,
    })
}

#[cfg(test)]
#[path = "params/tests.rs"]
mod tests;

pub(crate) fn parameter<'tcx>(
    tcx: TyCtxt<'tcx>,
    arg: &ArgAbi<'tcx, Ty<'tcx>>,
    types: &TypeContext,
) -> Result<Parameter, crate::error::ForgeError> {
    let size = arg.layout.size.bytes();
    let piece = |offset, ty, attrs: &ArgAttributes| {
        Ok::<_, crate::error::ForgeError>(Piece {
            offset,
            ty,
            attrs: attributes(attrs),
        })
    };
    let passing = match &arg.mode {
        PassMode::Ignore => Passing::Ignore,
        PassMode::Direct(attrs) => {
            let ty = scalar_or_vector(types, arg.layout.backend_repr)?;
            Passing::Direct(vec![piece(0, ty, attrs)?])
        }
        PassMode::Pair(a_attrs, b_attrs) => {
            let BackendRepr::ScalarPair { a, b, b_offset } = arg.layout.backend_repr else {
                return Err(crate::error::ForgeError::Message(
                    "Pair requires scalar-pair layout".into(),
                ));
            };
            Passing::Direct(vec![
                piece(0, primitive(types, a.primitive())?, a_attrs)?,
                piece(b_offset.bytes(), primitive(types, b.primitive())?, b_attrs)?,
            ])
        }
        PassMode::Indirect {
            attrs,
            address_space,
            mode,
        } => {
            let align = attrs.pointee_align.unwrap_or(arg.layout.align).bytes();
            let mut ir_attrs = attributes(attrs);
            match mode {
                IndirectMode::Pointer => {}
                IndirectMode::OnStack => {
                    ir_attrs.byval = Some(types.array_ty(TypeId::I8, size));
                    ir_attrs.align = u32::try_from(align).map_err(|_| {
                        crate::error::ForgeError::Message(
                            "ABI argument alignment exceeds IR range".into(),
                        )
                    })?;
                }
                // byref 不创建调用方副本，不能冒充普通间接或 byval。
                IndirectMode::AmdgpuKernelArg => {
                    return Err(crate::error::ForgeError::Message(
                        "ABI borrowed kernel argument requires a byref parameter contract".into(),
                    ));
                }
            }
            let space = address_space.unwrap_or(tcx.data_layout.default_address_space);
            types.borrow_mut().data_layout.pointer_layout.insert(
                space.0,
                (
                    tcx.data_layout.pointer_size_in(space).bytes() as u32,
                    tcx.data_layout.pointer_align_in(space).bytes() as u32,
                ),
            );
            Passing::Indirect {
                align,
                pointer: types.pointer_ty(space.0),
                attrs: ir_attrs,
            }
        }
        PassMode::IndirectUnsized { attrs, meta_attrs } => {
            let pointer_ty = Ty::new_mut_ptr(tcx, arg.layout.ty);
            let pointer = MonoLayoutCx(tcx).layout_of(pointer_ty).map_err(|error| {
                crate::error::ForgeError::Message(format!("unsized ABI pointer layout: {error:?}"))
            })?;
            let BackendRepr::ScalarPair { a, b, b_offset } = pointer.backend_repr else {
                return Err(crate::error::ForgeError::Message(
                    "unsized ABI requires a wide pointer representation".into(),
                ));
            };
            Passing::UnsizedIndirect {
                parts: [
                    piece(0, primitive(types, a.primitive())?, attrs)?,
                    piece(
                        b_offset.bytes(),
                        primitive(types, b.primitive())?,
                        meta_attrs,
                    )?,
                ],
            }
        }
        PassMode::Cast {
            pad_i32_count,
            cast,
        } => cast_passing(cast, usize::from(*pad_i32_count), types)?,
    };
    Ok(Parameter { size, passing })
}

fn result<'tcx>(
    tcx: TyCtxt<'tcx>,
    arg: &ArgAbi<'tcx, Ty<'tcx>>,
    types: &TypeContext,
) -> Result<Parameter, crate::error::ForgeError> {
    // 与LLVM后端一致：间接返回只能是隐藏结果指针，不能继承形参的栈副本／byref模式。
    if let PassMode::Indirect { mode, .. } = &arg.mode
        && *mode != IndirectMode::Pointer
    {
        return Err(crate::error::ForgeError::Message(
            "indirect ABI result requires a pointer contract".into(),
        ));
    }
    let mut result = parameter(tcx, arg, types)?;
    if matches!(result.passing, Passing::UnsizedIndirect { .. }) {
        return Err(crate::error::ForgeError::Message(
            "unsized ABI return requires a sized result".into(),
        ));
    }
    if let Passing::Cast { padding, .. } = &mut result.passing {
        *padding = 0;
    }
    // Pair 的属性描述两个独立形参；返回时它是一个复合结果，rustc 不把
    // 成员的 signext/zeroext 加到返回边界。不能把参数属性机械复用于返回。
    if matches!(arg.mode, PassMode::Pair(..))
        && let Passing::Direct(parts) = &mut result.passing
    {
        for part in parts {
            part.attrs = ParamAttributes::default();
        }
    }
    Ok(result)
}

pub(crate) fn definition<'tcx>(
    tcx: TyCtxt<'tcx>,
    compilation: &crate::compile::Compilation,
    instance: &Instance<'tcx>,
    types: &TypeContext,
) -> Result<Boundary, crate::error::ForgeError> {
    let abi = MonoLayoutCx(tcx)
        .fn_abi_of_instance(*instance, ty::List::empty())
        .map_err(|e| crate::error::ForgeError::Message(format!("definition FnAbi: {e:?}")))?;
    Ok(Boundary {
        convention: super::convention(tcx, compilation, abi.conv)?,
        variadic_fixed: abi.c_variadic.then_some(abi.fixed_count as usize),
        params: abi
            .args
            .iter()
            .map(|arg| parameter(tcx, arg, types))
            .collect::<Result<_, _>>()?,
        result: result(tcx, &abi.ret, types)?,
    })
}

pub(crate) fn callee_signature<'tcx>(
    tcx: TyCtxt<'tcx>,
    callee: Ty<'tcx>,
) -> Result<ty::PolyFnSig<'tcx>, crate::error::ForgeError> {
    match callee.kind() {
        ty::TyKind::FnPtr(tys, header) => Ok((*tys).with(*header)),
        ty::TyKind::FnDef(id, args) => Ok(tcx
            .fn_sig(*id)
            .instantiate(tcx, args.skip_binder())
            .skip_normalization()),
        _ => Err(crate::error::ForgeError::Message(format!(
            "callee has no function signature: {callee}"
        ))),
    }
}

pub(crate) fn call<'tcx>(
    tcx: TyCtxt<'tcx>,
    compilation: &crate::compile::Compilation,
    func: &Operand<'tcx>,
    body: &Body<'tcx>,
    extras: &[Ty<'tcx>],
    types: &TypeContext,
) -> Result<Boundary, crate::error::ForgeError> {
    call_with_instance(tcx, compilation, func, body, extras, types, None)
}

/// 与 [`call`] 相同，但允许调用方传入已解析的实例（`FnDef` 类型的 place 调用：
/// `callee_instance` 只认常量操作数，而直接调用同样需要实例的 FnAbi——例如
/// `#[track_caller]` 函数的隐式调用者位置参数）。
pub(crate) fn call_with_instance<'tcx>(
    tcx: TyCtxt<'tcx>,
    compilation: &crate::compile::Compilation,
    func: &Operand<'tcx>,
    body: &Body<'tcx>,
    extras: &[Ty<'tcx>],
    types: &TypeContext,
    resolved: Option<ty::Instance<'tcx>>,
) -> Result<Boundary, crate::error::ForgeError> {
    let extras = tcx.mk_type_list(extras);
    let cx = MonoLayoutCx(tcx);
    let abi = if let Some(instance) = resolved.or_else(|| callee_instance(tcx, func)) {
        cx.fn_abi_of_instance(instance, extras)
    } else {
        cx.fn_abi_of_fn_ptr(
            callee_signature(tcx, func.ty(&body.local_decls, tcx))?,
            extras,
        )
    }
    .map_err(|e| crate::error::ForgeError::Message(format!("call FnAbi: {e:?}")))?;
    Ok(Boundary {
        convention: super::convention(tcx, compilation, abi.conv)?,
        variadic_fixed: abi.c_variadic.then_some(abi.fixed_count as usize),
        params: abi
            .args
            .iter()
            .map(|arg| parameter(tcx, arg, types))
            .collect::<Result<_, _>>()?,
        result: result(tcx, &abi.ret, types)?,
    })
}
