//! 在已有 AST 仍可用时生成结构表达式；下游永远不扫描打印文本找符号。
use super::*;
use forge_ir::{
    DataBinaryOp as Op, DataExpression as Expr, DataExpressionKind as Kind, DataRelocation,
};

pub(super) fn collect(
    ctx: &TypeContext,
    store: &TypeStore,
    ty: TypeId,
    value: &GlobalInitVal,
    offset: u64,
    out: &mut Vec<DataRelocation>,
) -> Result<(), IrError> {
    if !needs_linking(value) {
        return Ok(());
    }
    match value {
        GlobalInitVal::Typed(value) => match &value.op {
            Operand::Global(name) => collect(
                ctx,
                store,
                ty,
                &GlobalInitVal::Expr(Box::new(ConstExpr::GlobalAddr(name.clone()))),
                offset,
                out,
            ),
            Operand::ConstExpr(expr) => collect(
                ctx,
                store,
                ty,
                &GlobalInitVal::Expr(Box::new(expr.clone())),
                offset,
                out,
            ),
            Operand::Agg(values) => collect(
                ctx,
                store,
                ty,
                &GlobalInitVal::Agg(
                    values
                        .iter()
                        .cloned()
                        .map(|v| GlobalInitVal::Typed(Box::new(v)))
                        .collect(),
                ),
                offset,
                out,
            ),
            _ => Err(error("unmodeled symbolic operand")),
        },
        GlobalInitVal::Agg(values) => {
            let layout = store.layout(ty)?;
            for (index, value) in values.iter().enumerate() {
                let (field, delta) = match store.get(ty) {
                    TypeEntry::Array { elem, .. } => (
                        *elem,
                        index as u64 * u64::from(store.allocation_size(*elem)),
                    ),
                    TypeEntry::Struct { fields, .. } => {
                        (fields[index].ty, u64::from(layout.field_offsets[index]))
                    }
                    _ => return Err(error("symbolic aggregate requires array or struct")),
                };
                collect(
                    ctx,
                    store,
                    field,
                    value,
                    offset
                        .checked_add(delta)
                        .ok_or_else(|| error("data offset overflow"))?,
                    out,
                )?;
            }
            Ok(())
        }
        GlobalInitVal::Expr(expr) => {
            if let TypeEntry::Vector { elem, len } = store.get(ty) {
                for lane in 0..*len {
                    let scalar = match expr.as_ref() {
                        ConstExpr::Splat(_, inner) => (**inner).clone(),
                        ConstExpr::GetElementPtr { .. } => {
                            let mut scalar = (**expr).clone();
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
                            for (ty, value) in indices {
                                select_lane(ty, value, lane, *len)?;
                            }
                            scalar
                        }
                        _ => return Err(error("symbolic vector expression is not modeled")),
                    };
                    collect(
                        ctx,
                        store,
                        *elem,
                        &GlobalInitVal::Expr(Box::new(scalar)),
                        offset + u64::from(lane) * u64::from(store.size_bytes(*elem)),
                        out,
                    )?;
                }
                return Ok(());
            }
            let value = expression(ctx, store, ty, expr)?;
            out.push(DataRelocation { offset, value });
            Ok(())
        }
        _ => Err(error("unmodeled symbolic initializer")),
    }
}

fn expression(
    ctx: &TypeContext,
    store: &TypeStore,
    ty: TypeId,
    value: &ConstExpr,
) -> Result<Expr, IrError> {
    let bits = store
        .scalar_bits(ty)
        .ok_or_else(|| error("data expression needs scalar result"))?;
    let unsupported = |reason: &str| Expr {
        bits,
        kind: Kind::Unsupported(reason.into()),
    };
    let kind = match value {
        ConstExpr::GlobalAddr(name) => {
            let TypeEntry::Pointer { addr_space } = store.get(ty) else {
                return Err(error("symbol address needs pointer type"));
            };
            Kind::Symbol {
                name: name.trim_start_matches('@').into(),
                addr_space: *addr_space,
            }
        }
        ConstExpr::Int(n) => Kind::Integer(Big::from(*n)),
        ConstExpr::UInt(n) => Kind::Integer(Big::from(*n)),
        ConstExpr::Null => Kind::Integer(Big::U_ZERO),
        ConstExpr::PtrToInt { op_ty, op, to_ty }
        | ConstExpr::IntToPtr { op_ty, op, to_ty }
        | ConstExpr::Bitcast { op_ty, op, to_ty } => {
            if to_type_result(to_ty, ctx)? != ty {
                return Err(error("symbolic cast result type mismatch"));
            }
            let source = to_type_result(const_gep::result_type(op_ty, op), ctx)?;
            let snapshot = ctx.borrow();
            if matches!(value, ConstExpr::PtrToInt { .. })
                && (!snapshot.is_ptr(source) || !store.is_int(ty))
                || matches!(value, ConstExpr::IntToPtr { .. })
                    && (!snapshot.is_int(source) || !store.is_ptr(ty))
            {
                return Err(error("invalid symbolic pointer conversion"));
            }
            let child = expression(ctx, &snapshot, source, op)?;
            if matches!(value, ConstExpr::Bitcast { .. }) && child.bits != bits {
                return Err(error("bitcast changes value width"));
            }
            Kind::Resize {
                value: Box::new(child),
                signed: false,
            }
        }
        ConstExpr::Cast {
            op,
            src_ty,
            src,
            to,
        } => {
            if to_type_result(to, ctx)? != ty {
                return Err(error("symbolic cast result type mismatch"));
            }
            if !matches!(op.as_str(), "trunc" | "zext" | "sext") {
                return Ok(unsupported("symbolic cast is not modeled"));
            }
            let source = to_type_result(const_gep::result_type(src_ty, src), ctx)?;
            let snapshot = ctx.borrow();
            let source_bits = snapshot
                .scalar_bits(source)
                .ok_or_else(|| error("symbolic cast needs scalar source"))?;
            if !snapshot.is_int(source)
                || !store.is_int(ty)
                || if op == "trunc" {
                    bits >= source_bits
                } else {
                    bits <= source_bits
                }
            {
                return Err(error("invalid symbolic integer cast width"));
            }
            Kind::Resize {
                value: Box::new(expression(ctx, &snapshot, source, src)?),
                signed: op == "sext",
            }
        }
        ConstExpr::GetElementPtr {
            indexed_ty,
            op_ty,
            ptr,
            indices,
        } => {
            let pointer = const_gep::result_type(op_ty, ptr);
            if to_type_result(pointer, ctx)? != ty {
                return Err(error("symbolic GEP result type mismatch"));
            }
            let mut indexed = to_type_result(indexed_ty, ctx)?;
            let mut address = expression(ctx, store, ty, ptr)?;
            for (position, (index_ty, index)) in indices.iter().enumerate() {
                let index_ty = to_type_result(const_gep::result_type(index_ty, index), ctx)?;
                let snapshot = ctx.borrow();
                if !snapshot.is_int(index_ty) {
                    return Err(error("GEP index needs integer type"));
                }
                let index = expression(ctx, &snapshot, index_ty, index)?;
                let layout = snapshot.layout(indexed)?;
                if !layout.fixed {
                    return Err(error("GEP requires fixed storage layout"));
                }
                let stride = if position == 0 {
                    layout.allocation_size
                } else {
                    match snapshot.get(indexed) {
                        TypeEntry::Struct { fields, .. } => {
                            let field = index
                                .evaluate(&|_, _| Err(error("GEP struct index must be constant")))?
                                .try_to_u64()
                                .and_then(|v| usize::try_from(v).ok())
                                .filter(|&v| v < fields.len())
                                .ok_or_else(|| error("GEP struct field out of range"))?;
                            indexed = fields[field].ty;
                            address = binary(
                                Op::Add,
                                address,
                                Expr::integer(bits, layout.field_offsets[field]),
                            );
                            continue;
                        }
                        TypeEntry::Array { elem, .. } => {
                            indexed = *elem;
                            snapshot.allocation_size(indexed)
                        }
                        TypeEntry::Vector { elem, .. } => {
                            indexed = *elem;
                            snapshot.size_bytes(indexed)
                        }
                        _ => return Err(error("GEP cannot index into scalar")),
                    }
                };
                let index = Expr {
                    bits,
                    kind: Kind::Resize {
                        value: Box::new(index),
                        signed: true,
                    },
                };
                address = binary(
                    Op::Add,
                    address,
                    binary(Op::Mul, index, Expr::integer(bits, stride)),
                );
            }
            return Ok(address);
        }
        ConstExpr::Binary {
            op,
            flags,
            lhs,
            rhs,
        } => {
            // 溢出标记影响 poison 语义，尚未实现时不得丢掉它并当成普通回绕。
            if !flags.is_empty() {
                return Ok(unsupported("flagged symbolic arithmetic is not modeled"));
            }
            let op = match op.as_str() {
                "add" => Op::Add,
                "sub" => Op::Sub,
                "mul" => Op::Mul,
                "and" => Op::And,
                "or" => Op::Or,
                "xor" => Op::Xor,
                "shl" => Op::Shl,
                "lshr" => Op::LShr,
                "ashr" => Op::AShr,
                "udiv" => Op::UDiv,
                "sdiv" => Op::SDiv,
                "urem" => Op::URem,
                "srem" => Op::SRem,
                _ => return Ok(unsupported("symbolic arithmetic operation is not modeled")),
            };
            Kind::Binary {
                op,
                lhs: Box::new(expression(ctx, store, ty, lhs)?),
                rhs: Box::new(expression(ctx, store, ty, rhs)?),
            }
        }
        ConstExpr::AddrSpaceCast { .. } => {
            return Ok(unsupported(
                "address-space conversion requires a target provider",
            ));
        }
        ConstExpr::Ptrauth(args) => {
            validate_ptrauth(args)?;
            return Ok(unsupported(
                "pointer authentication requires a target provider",
            ));
        }
        _ => return Ok(unsupported("symbolic data expression is not modeled")),
    };
    Ok(Expr { bits, kind })
}

fn binary(op: Op, lhs: Expr, rhs: Expr) -> Expr {
    Expr {
        bits: lhs.bits,
        kind: Kind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
    }
}
