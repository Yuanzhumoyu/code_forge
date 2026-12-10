//! 全局初值使用目标内存表示。数组步长和结构字段偏移必须与寻址共享布局，
//! 不能通过连续 append 或宿主整数宽度重新推导；所有 padding 确定性填零。
//! 符号字段同时生成结构重定位；打印文本不参与下游链接求值。
use super::*;
use forge_ir::ir::function::GlobalInitExpression;
use forge_ir::util::big::Big;
mod relocations;

/// 指针认证的输入约束属于表达式语义，与是否具备执行它的目标提供者无关。
/// 这里的 i32/i64 是该表达式的固定字段类型，不是宿主或目标指针宽度。
pub(super) fn validate_ptrauth(args: &[(ParsedType, ConstExpr)]) -> Result<(), IrError> {
    if !(2..=4).contains(&args.len()) {
        return Err(error("constant ptrauth requires two to four arguments"));
    }
    let is_ptr = |ty: &ParsedType| matches!(ty, ParsedType::Ptr | ParsedType::PtrAddrSpace(_));
    if !is_ptr(&args[0].0) {
        return Err(error("constant ptrauth base pointer must be a pointer"));
    }
    if !matches!(
        &args[1],
        (ParsedType::Int(32), ConstExpr::Int(_) | ConstExpr::UInt(_))
    ) {
        return Err(error("constant ptrauth key must be i32 constant"));
    }
    if let Some(disc) = args.get(2)
        && !matches!(
            disc,
            (ParsedType::Int(64), ConstExpr::Int(_) | ConstExpr::UInt(_))
        )
    {
        return Err(error(
            "constant ptrauth integer discriminator must be i64 constant",
        ));
    }
    if let Some((ty, _)) = args.get(3)
        && !is_ptr(ty)
    {
        return Err(error(
            "constant ptrauth address discriminator must be a pointer",
        ));
    }
    Ok(())
}

/// 链接期表达式可藏在聚合、splat 或转换内部，不能只检查全局初值的根节点。
fn needs_linking(value: &GlobalInitVal) -> bool {
    fn expr(value: &ConstExpr) -> bool {
        match value {
            ConstExpr::GlobalAddr(_) | ConstExpr::Ptrauth(_) => true,
            ConstExpr::PtrToInt { op, .. }
            | ConstExpr::IntToPtr { op, .. }
            | ConstExpr::Bitcast { op, .. }
            | ConstExpr::AddrSpaceCast { op, .. }
            | ConstExpr::Splat(_, op)
            | ConstExpr::Cast { src: op, .. } => expr(op),
            ConstExpr::GetElementPtr { ptr, indices, .. } => {
                expr(ptr) || indices.iter().any(|(_, i)| expr(i))
            }
            ConstExpr::Binary { lhs, rhs, .. } => expr(lhs) || expr(rhs),
            ConstExpr::Int(_)
            | ConstExpr::UInt(_)
            | ConstExpr::Float(_)
            | ConstExpr::Null
            | ConstExpr::Undef
            | ConstExpr::Poison
            | ConstExpr::Vector(_, _)
            | ConstExpr::Unsupported(_) => false,
        }
    }
    fn operand(value: &ParsedOperand) -> bool {
        match &value.op {
            Operand::Global(_) => true,
            Operand::ConstExpr(e) => expr(e),
            Operand::Agg(values) => values.iter().any(operand),
            Operand::Int(_)
            | Operand::UInt(_)
            | Operand::Wide(_)
            | Operand::Bool(_)
            | Operand::Float(_)
            | Operand::Null
            | Operand::ZeroInit
            | Operand::Undef
            | Operand::Poison
            | Operand::VecConst(_)
            | Operand::Local(_) => false,
        }
    }
    match value {
        GlobalInitVal::Expr(e) => expr(e),
        GlobalInitVal::Typed(value) => operand(value),
        GlobalInitVal::Agg(values) => values.iter().any(needs_linking),
        _ => false,
    }
}

/// 保存含符号初值的完整打印文本；链接只读结构重定位，无符号叶子复用字节打印。
fn link_text(
    ctx: &TypeContext,
    store: &TypeStore,
    ty: TypeId,
    value: &GlobalInitVal,
) -> Result<String, IrError> {
    if !needs_linking(value) {
        let bytes = encode_value(ctx, store, ty, value)?;
        return Ok(forge_ir_llvm_text::support::global_init::format(
            store, ty, &bytes,
        ));
    }
    match value {
        GlobalInitVal::Expr(e) => Ok(e.to_llvm_string()),
        GlobalInitVal::Typed(value) => match &value.op {
            Operand::Global(name) => Ok(format!("@{}", name.trim_start_matches('@'))),
            Operand::ConstExpr(e) => Ok(e.to_llvm_string()),
            Operand::Agg(values) => link_text(
                ctx,
                store,
                ty,
                &GlobalInitVal::Agg(
                    values
                        .iter()
                        .cloned()
                        .map(|value| GlobalInitVal::Typed(Box::new(value)))
                        .collect(),
                ),
            ),
            _ => Err(error("unmodeled symbolic initializer operand")),
        },
        GlobalInitVal::Agg(values) => {
            let (fields, packed, array) = match store.get(ty) {
                TypeEntry::Struct {
                    fields, is_packed, ..
                } => (
                    fields.iter().map(|f| f.ty).collect::<Vec<_>>(),
                    *is_packed,
                    false,
                ),
                TypeEntry::Array { elem, .. } => (vec![*elem; values.len()], false, true),
                _ => return Err(error("symbolic aggregate requires array or struct")),
            };
            if fields.len() != values.len() {
                return Err(error("symbolic aggregate element count mismatch"));
            }
            let mut texts = Vec::new();
            for (field, value) in fields.into_iter().zip(values) {
                let prefix = forge_ir_llvm_text::support::fmt_llvm_type(store, field);
                texts.push(format!("{prefix} {}", link_text(ctx, store, field, value)?));
            }
            let inner = texts.join(", ");
            Ok(if array {
                format!("[{inner}]")
            } else if packed {
                format!("<{{ {inner} }}>")
            } else {
                format!("{{ {inner} }}")
            })
        }
        _ => Err(error("unmodeled symbolic initializer")),
    }
}

pub(super) fn encode(
    ctx: &TypeContext,
    ty: TypeId,
    value: &GlobalInitVal,
) -> Result<Vec<u8>, IrError> {
    let (bytes, expression) = describe(ctx, ty, value)?;
    if matches!(expression, Some(GlobalInitExpression::LinkTime { .. })) {
        return Err(error(
            "symbolic initializer requires a relocation-aware consumer",
        ));
    }
    Ok(bytes)
}

/// 一个快照同时生成字节与求值状态；递归字段打印不重新取得类型锁。
pub(super) fn describe(
    ctx: &TypeContext,
    ty: TypeId,
    value: &GlobalInitVal,
) -> Result<(Vec<u8>, Option<GlobalInitExpression>), IrError> {
    let store = ctx.borrow();
    let bytes = encode_value(ctx, &store, ty, value)?;
    let expression = if needs_linking(value) {
        let mut relocations = Vec::new();
        relocations::collect(ctx, &store, ty, value, 0, &mut relocations)?;
        Some(GlobalInitExpression::LinkTime {
            text: link_text(ctx, &store, ty, value)?.into(),
            relocations,
        })
    } else if let GlobalInitVal::Expr(expr) = value {
        Some(GlobalInitExpression::Evaluated(
            expr.to_llvm_string().into(),
        ))
    } else {
        None
    };
    Ok((bytes, expression))
}

fn error(detail: impl std::fmt::Display) -> IrError {
    IrError::Semantic(format!("invalid global initializer: {detail}"))
}

fn zeroes(size: u32) -> Result<Vec<u8>, IrError> {
    let size = usize::try_from(size).map_err(|_| error("size exceeds host capacity"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| error("initializer allocation failed"))?;
    bytes.resize(size, 0);
    Ok(bytes)
}

fn put(out: &mut [u8], offset: u32, value: &[u8]) -> Result<(), IrError> {
    let start = offset as usize;
    let end = start
        .checked_add(value.len())
        .ok_or_else(|| error("field range overflow"))?;
    out.get_mut(start..end)
        .ok_or_else(|| error("field exceeds object"))?
        .copy_from_slice(value);
    Ok(())
}

pub(super) fn integer(store: &TypeStore, ty: TypeId, value: &Big) -> Result<Vec<u8>, IrError> {
    let bits = store
        .scalar_bits(ty)
        .ok_or_else(|| error("integer literal requires a scalar type"))?;
    let size = store.layout(ty)?.size;
    // 先按目标位宽取模：负值符号扩展、非字节整数顶端无效位清零，均不依赖 i64。
    let Big::Unsigned(value) = value.truncate_to_bits(bits) else {
        return Err(error("integer bit pattern expected"));
    };
    let raw = value.to_le_bytes();
    let mut bytes = zeroes(size)?;
    let used = bytes.len().min(raw.len());
    bytes[..used].copy_from_slice(&raw[..used]);
    if store.data_layout.endianness == Endianness::Big {
        bytes.reverse();
    }
    Ok(bytes)
}

fn float(store: &TypeStore, ty: TypeId, value: f64) -> Result<Vec<u8>, IrError> {
    let bits = match store.get(ty) {
        TypeEntry::Float { fmt: FloatFmt::F16 } => u64::from(f32_to_f16_bits(value as f32)),
        TypeEntry::Float {
            fmt: FloatFmt::BF16,
        } => u64::from(f32_to_bf16_bits(value as f32)),
        TypeEntry::Float { fmt: FloatFmt::F32 } => u64::from((value as f32).to_bits()),
        TypeEntry::Float { fmt: FloatFmt::F64 } => value.to_bits(),
        TypeEntry::Float {
            fmt: FloatFmt::F128,
        } => {
            // f64 的有限值可精确嵌入 binary128；零、Inf、NaN 直接保留符号与载荷。
            let raw = value.to_bits();
            let sign = u128::from(raw >> 63) << 127;
            let bits = if !value.is_finite() {
                sign | (0x7fffu128 << 112) | (u128::from(raw & ((1u64 << 52) - 1)) << 60)
            } else if value == 0.0 {
                sign
            } else {
                Big::from_f64(value)
                    .and_then(|number| number.to_float_bits(forge_ir::util::big::FloatFormat::F128))
                    .ok_or_else(|| error("cannot encode binary128"))?
            };
            return integer(store, ty, &Big::from(bits));
        }
        TypeEntry::Float { fmt } => {
            return Err(error(format!(
                "decimal float format {} is not modeled",
                fmt.name()
            )));
        }
        _ => return Err(error("floating literal requires a float type")),
    };
    integer(store, ty, &Big::from(bits))
}

fn encode_value(
    ctx: &TypeContext,
    store: &TypeStore,
    ty: TypeId,
    value: &GlobalInitVal,
) -> Result<Vec<u8>, IrError> {
    let layout = store.layout(ty)?;
    if !layout.fixed {
        return Err(error("initializer requires a fixed-size type"));
    }
    match value {
        GlobalInitVal::Typed(operand) => {
            // Void 只表示省略了嵌套聚合的类型；显式类型必须与容器成员一致。
            if !matches!(operand.ty, ParsedType::Void) && to_type_result(&operand.ty, ctx)? != ty {
                return Err(error("aggregate element type mismatch"));
            }
            let value = match &operand.op {
                Operand::Int(n) => GlobalInitVal::Int(*n),
                Operand::UInt(n) => GlobalInitVal::UInt(*n),
                Operand::Wide(n) => GlobalInitVal::Bits(n.clone()),
                Operand::Bool(n) => GlobalInitVal::Int(i64::from(*n)),
                Operand::Float(n) => GlobalInitVal::Float(*n),
                Operand::Null => GlobalInitVal::Null,
                Operand::ZeroInit | Operand::Undef | Operand::Poison => GlobalInitVal::ZeroInit,
                Operand::VecConst(lanes) => GlobalInitVal::Vector(lanes.clone()),
                Operand::ConstExpr(expr) => GlobalInitVal::Expr(Box::new(expr.clone())),
                Operand::Global(name) => {
                    GlobalInitVal::Expr(Box::new(ConstExpr::GlobalAddr(name.clone())))
                }
                Operand::Agg(values) => GlobalInitVal::Agg(
                    values
                        .iter()
                        .cloned()
                        .map(|value| GlobalInitVal::Typed(Box::new(value)))
                        .collect(),
                ),
                Operand::Local(_) => {
                    return Err(error("global initializer cannot reference a local value"));
                }
            };
            encode_value(ctx, store, ty, &value)
        }
        GlobalInitVal::Bits(n) => integer(store, ty, n),
        GlobalInitVal::Int(n) => integer(store, ty, &Big::from(*n)),
        GlobalInitVal::UInt(n) => integer(store, ty, &Big::from(*n)),
        GlobalInitVal::Float(n) => float(store, ty, *n),
        GlobalInitVal::ZeroInit => zeroes(layout.size),
        GlobalInitVal::Null if store.is_ptr(ty) => zeroes(layout.size),
        GlobalInitVal::Null => Err(error("null requires a pointer type")),
        GlobalInitVal::Str(bytes) => {
            let TypeEntry::Array { elem, len } = store.get(ty) else {
                return Err(error("string requires an i8 array"));
            };
            if !matches!(store.get(*elem), TypeEntry::Int { bits: 8 }) || *len != bytes.len() as u64
            {
                return Err(error("string length or element type mismatch"));
            }
            let mut out = zeroes(layout.size)?;
            let stride = store.allocation_size(*elem);
            for (i, byte) in bytes.iter().enumerate() {
                put(&mut out, i as u32 * stride, &[*byte])?;
            }
            Ok(out)
        }
        GlobalInitVal::Agg(values) => {
            let mut out = zeroes(layout.size)?;
            match store.get(ty) {
                TypeEntry::Array { elem, len } => {
                    if *len != values.len() as u64 {
                        return Err(error("array element count mismatch"));
                    }
                    let stride = store.allocation_size(*elem);
                    for (i, value) in values.iter().enumerate() {
                        put(
                            &mut out,
                            i as u32 * stride,
                            &encode_value(ctx, store, *elem, value)?,
                        )?;
                    }
                }
                TypeEntry::Struct { fields, .. } => {
                    if fields.len() != values.len() {
                        return Err(error("struct field count mismatch"));
                    }
                    for ((field, value), offset) in
                        fields.iter().zip(values).zip(layout.field_offsets)
                    {
                        put(
                            &mut out,
                            offset,
                            &encode_value(ctx, store, field.ty, value)?,
                        )?;
                    }
                }
                _ => return Err(error("aggregate literal requires an array or struct")),
            }
            Ok(out)
        }
        GlobalInitVal::Vector(lanes) => {
            let TypeEntry::Vector { elem, len } = store.get(ty) else {
                return Err(error("vector literal requires a vector type"));
            };
            if *len as usize != lanes.len() {
                return Err(error("vector lane count mismatch"));
            }
            let stride = store.size_bytes(*elem);
            let mut out = zeroes(layout.size)?;
            for (i, lane) in lanes.iter().enumerate() {
                let bytes = match lane {
                    VecLane::Int(n) if store.is_int(*elem) || store.is_ptr(*elem) => {
                        integer(store, *elem, &Big::from(*n))?
                    }
                    VecLane::UInt(n) if store.is_int(*elem) || store.is_ptr(*elem) => {
                        integer(store, *elem, &Big::from(*n))?
                    }
                    VecLane::Wide(n) if store.is_int(*elem) || store.is_ptr(*elem) => {
                        integer(store, *elem, n)?
                    }
                    VecLane::Float(n) => float(store, *elem, *n)?,
                    _ => return Err(error("vector lane value category mismatch")),
                };
                put(&mut out, i as u32 * stride, &bytes)?;
            }
            Ok(out)
        }
        GlobalInitVal::Expr(expr) => {
            // 符号表达式不经把地址当零的旧标量求值器；结构构造负责类型与布局校验。
            // 占位字段始终清零，只有全部符号求值成功后消费者才可写入并发布。
            if needs_linking(value) {
                return zeroes(layout.size);
            }
            match expr.as_ref() {
                ConstExpr::Null | ConstExpr::Undef | ConstExpr::Poison => {
                    return zeroes(layout.size);
                }
                ConstExpr::Float(value) => return float(store, ty, *value),
                ConstExpr::Vector(_, lanes) if lanes.is_empty() => return zeroes(layout.size),
                ConstExpr::Vector(_, lanes) => {
                    return encode_value(ctx, store, ty, &GlobalInitVal::Vector(lanes.clone()));
                }
                ConstExpr::Bitcast { op_ty, op, .. } => {
                    let source_ty = to_type_result(op_ty, ctx)?;
                    let snapshot = ctx.borrow();
                    let bytes =
                        encode_value(ctx, &snapshot, source_ty, &GlobalInitVal::Expr(op.clone()))?;
                    if bytes.len() != layout.size as usize {
                        return Err(error("bitcast changes storage size"));
                    }
                    return Ok(bytes);
                }
                ConstExpr::GetElementPtr { .. } if store.is_vector(ty) => {
                    return vector_gep(ctx, store, ty, expr);
                }
                _ => {}
            }
            if let ConstExpr::Splat(elem_text, inner) = expr.as_ref() {
                let TypeEntry::Vector { elem, len } = store.get(ty) else {
                    return Err(error("splat requires a fixed vector"));
                };
                if to_type_result(elem_text, ctx)? != *elem {
                    return Err(error("splat element type mismatch"));
                }
                let value = match inner.as_ref() {
                    ConstExpr::Float(value) => GlobalInitVal::Float(*value),
                    _ => GlobalInitVal::Expr(inner.clone()),
                };
                let lane = encode_value(ctx, store, *elem, &value)?;
                let mut out = zeroes(layout.size)?;
                for i in 0..*len {
                    put(&mut out, i * lane.len() as u32, &lane)?;
                }
                return Ok(out);
            }
            integer(store, ty, &Big::from(const_expr_value(ctx, expr)?))
        }
    }
}

/// 常量向量 GEP 按 lane 求值；每个 lane 复用标量目标宽度与布局算法。
fn vector_gep(
    ctx: &TypeContext,
    store: &TypeStore,
    ty: TypeId,
    expression: &ConstExpr,
) -> Result<Vec<u8>, IrError> {
    let TypeEntry::Vector { elem, len } = store.get(ty) else {
        unreachable!()
    };
    let mut out = zeroes(store.layout(ty)?.size)?;
    let stride = store.size_bytes(*elem);
    for lane in 0..*len {
        let mut scalar = expression.clone();
        let ConstExpr::GetElementPtr {
            op_ty,
            ptr,
            indices,
            ..
        } = &mut scalar
        else {
            unreachable!()
        };
        select_lane(op_ty, ptr, lane, *len)?;
        for (index_ty, index) in indices {
            select_lane(index_ty, index, lane, *len)?;
        }
        put(
            &mut out,
            lane * stride,
            &integer(store, *elem, &Big::from(const_expr_value(ctx, &scalar)?))?,
        )?;
    }
    Ok(out)
}

fn select_lane(
    ty: &mut ParsedType,
    expression: &mut ConstExpr,
    lane: u32,
    lanes: u32,
) -> Result<(), IrError> {
    let ParsedType::Vec(len, elem) = ty else {
        return Ok(());
    };
    if *len != lanes {
        return Err(error("vector GEP lane count mismatch"));
    }
    *ty = (**elem).clone();
    *expression = match expression {
        ConstExpr::Vector(_, values) if values.is_empty() => ConstExpr::Null,
        ConstExpr::Vector(_, values) if values.len() == lanes as usize => {
            match &values[lane as usize] {
                VecLane::Int(n) => ConstExpr::Int(*n),
                VecLane::UInt(n) => ConstExpr::UInt(*n),
                VecLane::Wide(_) => return Err(error("wide vector GEP index is not modeled")),
                VecLane::Float(_) => return Err(error("GEP index must be integer")),
            }
        }
        ConstExpr::Null | ConstExpr::Undef | ConstExpr::Poison => ConstExpr::Null,
        ConstExpr::Splat(_, value) => (**value).clone(),
        _ => return Err(error("unsupported vector GEP operand")),
    };
    Ok(())
}
