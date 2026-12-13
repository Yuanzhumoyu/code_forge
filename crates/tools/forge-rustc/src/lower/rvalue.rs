//! Rvalue / Operand / 二元一元运算 lowering。
use super::*;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(crate) fn lower_rvalue(&mut self, rvalue: &Rvalue<'tcx>) -> Result<Value, ForgeError> {
        match rvalue {
            Rvalue::Use(op, _) => self.lower_operand(op),
            Rvalue::BinaryOp(bin_op, (op1, op2)) => {
                // 所有整数除法直接表达 MIR 语义；宽度与常量特化归统一 IR 管线。
                let lhs = self.lower_operand(op1)?;
                let rhs = self.lower_operand(op2)?;
                // 符号性决定 sdiv/udiv、srem/urem、sshr/ushr 的选择
                // （forge-ir 的 Int 类型不带符号位，必须从 MIR 操作数类型推导）
                let op1_ty = op1.ty(&self.body.local_decls, self.tcx);
                let signed = op1_ty.is_signed();
                // MIR 已决定操作数类型，不执行 C 式整数提升。移位的计数可有独立
                // 位宽；同型运算若收到不同 IR 类型，应暴露投影错误而非猜测修正。
                self.lower_binary_op(*bin_op, lhs, rhs, signed, op1_ty)
            }
            Rvalue::UnaryOp(un_op, op) => {
                // PtrMetadata 和赋值共用目标 ScalarPair 布局；常量也必须保留第二分量。
                if *un_op == mir::UnOp::PtrMetadata {
                    if super::pointer::pointer_layout(
                        self.tcx,
                        op.ty(&self.body.local_decls, self.tcx),
                        self.builder.type_ctx(),
                    )?
                    .is_some()
                    {
                        return self.pointer_operand(op)?.1.ok_or_else(|| {
                            ForgeError::Message("pointer metadata is missing".into())
                        });
                    }
                }
                let val = self.lower_operand(op)?;
                let is_bool = op.ty(&self.body.local_decls, self.tcx).is_bool();
                self.lower_unary_op(*un_op, val, is_bool)
            }
            Rvalue::Cast(cast_kind, op, to_ty) => {
                let op_ty = op.ty(&self.body.local_decls, self.tcx);
                if *cast_kind == mir::CastKind::Transmute {
                    // 赋值与内建调用已经使用对象入口，禁止标量路径吞掉完整聚合。
                    return Err(ForgeError::Message(
                        "transmute requires an object destination".into(),
                    ));
                }
                // 函数项和无捕获闭包没有可加载的地址表示，必须解析实际适配实例。
                // 与 rustc SSA 后端使用同一入口，保留 track_caller 等重化语义。
                match cast_kind {
                    mir::CastKind::PointerCoercion(
                        ty::adjustment::PointerCoercion::ReifyFnPointer(_),
                        _,
                    ) => {
                        let ty::FnDef(def_id, args) = *op_ty.kind() else {
                            return Err(ForgeError::Message(
                                "function pointer reification requires a function item".into(),
                            ));
                        };
                        let instance = ty::Instance::resolve_for_fn_ptr(
                            self.tcx,
                            ty::TypingEnv::fully_monomorphized(),
                            def_id,
                            args.no_bound_vars().ok_or_else(|| {
                                ForgeError::Message(
                                    "function pointer retains bound arguments".into(),
                                )
                            })?,
                        )
                        .ok_or_else(|| {
                            ForgeError::Message("function pointer instance is unresolved".into())
                        })?;
                        return Ok(self.fn_addr_value(&instance));
                    }
                    mir::CastKind::PointerCoercion(
                        ty::adjustment::PointerCoercion::ClosureFnPointer(_),
                        _,
                    ) => {
                        let ty::Closure(def_id, args) = *op_ty.kind() else {
                            return Err(ForgeError::Message(
                                "closure pointer coercion requires a closure".into(),
                            ));
                        };
                        let instance = ty::Instance::resolve_closure(
                            self.tcx,
                            def_id,
                            args,
                            ty::ClosureKind::FnOnce,
                        );
                        return Ok(self.fn_addr_value(&instance));
                    }
                    _ => {}
                }
                let val = self.lower_operand(op)?;
                let to_type = map_type(*to_ty, self.tcx, self.builder.type_ctx())?;
                match cast_kind {
                    // Rust as 对 NaN/越界有确定结果；不能用 LLVM 风格 poison 转换
                    // 或某台机器的截断指令代替。目标符号性属于源语言，不属于 ISA。
                    rustc_middle::mir::CastKind::FloatToInt => Ok(if to_ty.is_signed() {
                        self.builder.fptosi_sat(val, to_type)
                    } else {
                        self.builder.fptoui_sat(val, to_type)
                    }),
                    rustc_middle::mir::CastKind::IntToFloat => Ok(if op_ty.is_signed() {
                        self.builder.sitofp(val, to_type)
                    } else {
                        self.builder.uitofp(val, to_type)
                    }),
                    rustc_middle::mir::CastKind::FloatToFloat => {
                        let from = self.builder.value_type(val).expect("float source type");
                        let types = self.builder.type_ctx();
                        let source_bits = types.scalar_bits(from).expect("float width");
                        let target_bits = types.scalar_bits(to_type).expect("float width");
                        Ok(if from == to_type {
                            val
                        } else if source_bits < target_bits {
                            self.builder.fpext(val, to_type)
                        } else {
                            self.builder.fptrunc(val, to_type)
                        })
                    }
                    rustc_middle::mir::CastKind::IntToInt => {
                        super::integer::cast(&mut self.builder, val, to_type, op_ty.is_signed())
                    }
                    // **指针 ↔ 整数**（v27 M6-119）：`x as usize` 是
                    // `PointerExposeProvenance`、`usize as *T` 是
                    // `PointerWithExposedProvenance`。旧实现让它们落进 `_ => Ok(val)`
                    // ⇒ 返回指针类型的值，随后 `(end as usize - ptr as usize) / 4`
                    // 变成 `udiv ptr %x, i64 4`：O0 能编（不跑 pass），`-O1` 之后
                    // verifier 报 `TypeMismatch { Udiv, expected: t_ptr, found: t_i64 }`
                    //（实测 `Iter::len` 的除法）。这里显式转一次。
                    rustc_middle::mir::CastKind::PointerExposeProvenance => {
                        Ok(self.builder.ptrtoint(val, to_type))
                    }
                    rustc_middle::mir::CastKind::PointerWithExposedProvenance => {
                        Ok(self.builder.inttoptr(val, to_type))
                    }
                    rustc_middle::mir::CastKind::PtrToPtr
                    | rustc_middle::mir::CastKind::FnPtrToPtr => Ok(val),
                    _ => Ok(val),
                }
            }
            // v27 TLS：`&TLS` / 读写 TLS 静态用的是**专门的 rvalue**（不是 const 路径）。
            // 以前它落到 `unsupported rvalue`（fail-closed，不是静默错值）；现在走动态 TLS。
            Rvalue::ThreadLocalRef(def_id) => self.tls_static_addr(*def_id),
            Rvalue::Ref(_, _, place) => {
                // &x / &mut x → 该 place 的栈地址
                Ok(self.place_addr(place))
            }
            Rvalue::RawPtr(_, place) => {
                // &raw const v / &v as *const → 该 place 的栈地址
                Ok(self.place_addr(place))
            }
            Rvalue::Discriminant(place) => self.read_discriminant(place),
            Rvalue::Repeat(op, _len) => self.lower_operand(op),
            Rvalue::Aggregate(_kind, _fields) => {
                // 结构体/元组构造 → 返回 0 占位
                Ok(self.builder.constant(0i32))
            }
            _ => Err(ForgeError::Message(format!(
                "unsupported rvalue: {:?}",
                rvalue
            ))),
        }
    }
    pub(crate) fn lower_operand(&mut self, operand: &Operand<'tcx>) -> Result<Value, ForgeError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                // 标量 place 读取：计算地址后 load（聚合整体移动暂不支持，
                // 由 move/copy 的 place 投影场景逐步处理）
                self.load_place(place)
            }
            Operand::Constant(constant) => {
                let ty = map_type(constant.const_.ty(), self.tcx, self.builder.type_ctx())?;
                // 地址值和存放地址的分配由 pointer_operand 区分；保留偏移与函数身份。
                use rustc_middle::ty::TyKind;
                if matches!(
                    constant.const_.ty().kind(),
                    TyKind::Ref(..) | TyKind::RawPtr(..) | TyKind::FnPtr(..)
                ) {
                    return Ok(self
                        .pointer_operand(&Operand::Constant(constant.clone()))?
                        .0);
                }
                // `FnDef` 直接作为值（`take as fn(..)` 的另一形态：MIR 的常量类型就是
                // `FnDef`）：解析实例 → 符号地址（与上面 `GlobalAlloc::Function` 同路）。
                if let TyKind::FnDef(def_id, substs) = constant.const_.ty().kind()
                    && let Some(inst) = ty::Instance::try_resolve(
                        self.tcx,
                        ty::TypingEnv::fully_monomorphized(),
                        *def_id,
                        substs.skip_binder(),
                    )
                    .ok()
                    .flatten()
                {
                    return Ok(self.fn_addr_value(&inst));
                }
                // 聚合常量也可能按一个标量传递；先保留完整存储，再按既定 ABI 读取。
                // 特别是 Option<&T> 的 Scalar::Ptr，不能在整数求值失败时默认为零。
                if !matches!(
                    constant.const_.ty().kind(),
                    TyKind::Bool
                        | TyKind::Char
                        | TyKind::Int(_)
                        | TyKind::Uint(_)
                        | TyKind::Float(_)
                ) && layout_bytes(self.tcx, constant.const_.ty()) != 0
                {
                    let base = self.operand_temp(constant.const_.ty())?;
                    self.store_constant(base, constant.const_)?;
                    let value_ty = self.scalar_agg_int_ty(constant.const_.ty()).unwrap_or(ty);
                    return Ok(self.load_ty(base, value_ty));
                }
                // 求值标量常量：用 ScalarInt 自身位宽取位（s.size()），再按
                // 类型位宽分派——不能对 size 1/2/4 的标量调 to_i64()（固定 8
                // 字节，size<8 时 rustc 断言 ICE：expected int of size 8）。
                // 先试已求值标量；未求值常量（如
                // `<i32 as SizedTypeProperties>::ALIGN/SIZE` trait 关联常量）
                // 用 tcx 求值（TypingEnv::fully_monomorphized 适合单态化
                // codegen），否则 unwrap_or(0) 会把 ALIGN/SIZE 错误地当 0，
                // 导致 misaligned/null 检查链全部算错。
                let scalar = constant.const_.try_to_scalar_int().or_else(|| {
                    let mir::ConstValue::Scalar(value) =
                        self.eval_constant(constant.const_).ok()?
                    else {
                        return None;
                    };
                    super::const_eval::scalar_bits(self.tcx, value)
                });
                if ty.is_float() {
                    // 浮点常量：位模式经 Fconst 加载到 FPR——iconst 走 GPR
                    // mov_imm，fadd/fcmp 等 FPR 运算会读到 GPR 里的垃圾值
                    let bits = scalar.map(|s| s.to_bits(s.size())).unwrap_or(0);
                    if crate::trace::trace_enabled("CONST", self.compilation.traces()) {
                        eprintln!("[forge] fconst ty={ty} bits={bits:#x} scalar={scalar:?}");
                    }
                    return Ok(self.builder.const_float(bits as u64, ty));
                }
                // **128 位整数常量（v27 M5 · M-E）**：16 字节标量**不能**截成 `i64`
                // （下面那组 1/2/4/8 分支的 `_ => bits as i64` 会丢掉高 64 位）。
                // 走 `Big` 通道，由 `iconst_big` 生成真正的 i128 常量。
                if let Some(s) = scalar
                    && s.size().bytes() == 16
                {
                    let bits = s.to_bits(s.size());
                    let v = bits as i128;
                    if crate::trace::trace_enabled("CONST", self.compilation.traces()) {
                        eprintln!("[forge] i128const ty={ty} val={v} (0x{bits:032x})");
                    }
                    return Ok(self.builder.const_int(v, ty));
                }
                let val = scalar
                    .map(|s| {
                        let bits = s.to_bits(s.size());
                        // WA-36：按 rustc 类型符号性扩展窄常量——u8/u16 常量
                        // 零扩展（位模式：0xFC→252），i8/i16 符号扩展（0xFC→-4）。
                        // 原实现恒 signed sext：u8 常量 0xFC 变 -4（全 F），与
                        // load（movzx 零扩展 252）icmp 不等（u8 高字节常量
                        // 比较误判实证）。等宽（i32/i64）两侧扩展一致无差。
                        let signed = constant.const_.ty().is_signed();
                        match s.size().bytes() {
                            1 if signed => (bits as u8 as i8) as i64,
                            1 => bits as u8 as i64,
                            2 if signed => (bits as u16 as i16) as i64,
                            2 => bits as u16 as i64,
                            4 => (bits as u32 as i32) as i64,
                            _ => bits as i64,
                        }
                    })
                    .unwrap_or(0);
                if crate::trace::trace_enabled("CONST", self.compilation.traces()) {
                    eprintln!("[forge] iconst ty={ty} val={val} scalar={scalar:?}");
                }
                Ok(self.builder.const_int(val, ty))
            }
            Operand::RuntimeChecks(_) => Ok(self.builder.constant(0i32)),
        }
    }
    /// checked 算术（`*WithOverflow`）：返回值与溢出标志。
    pub(crate) fn lower_checked_op(
        &mut self,
        op: mir::BinOp,
        lhs: Value,
        rhs: Value,
        signed: bool,
    ) -> Result<(Value, Value), ForgeError> {
        let (v, f) = match op {
            mir::BinOp::AddWithOverflow => {
                if signed {
                    self.builder.sadd_overflow(lhs, rhs)
                } else {
                    self.builder.uadd_overflow(lhs, rhs)
                }
            }
            mir::BinOp::SubWithOverflow => {
                if signed {
                    self.builder.ssub_overflow(lhs, rhs)
                } else {
                    self.builder.usub_overflow(lhs, rhs)
                }
            }
            mir::BinOp::MulWithOverflow => {
                if signed {
                    self.builder.smul_overflow(lhs, rhs)
                } else {
                    self.builder.umul_overflow(lhs, rhs)
                }
            }
            _ => {
                return Err(ForgeError::Message(format!(
                    "unsupported checked op: {:?}",
                    op
                )));
            }
        };
        Ok((v, f))
    }

    pub(crate) fn lower_binary_op(
        &mut self,
        op: mir::BinOp,
        lhs: Value,
        rhs: Value,
        signed: bool,
        op1_ty: Ty<'tcx>,
    ) -> Result<Value, ForgeError> {
        let is_fp = op1_ty.is_floating_point();
        // 运算保留原始位宽，包括 i1 与窄整数；ISA 的提升和拆肢不属于 MIR 层。
        match op {
            mir::BinOp::Add | mir::BinOp::AddWithOverflow | mir::BinOp::AddUnchecked => {
                if is_fp {
                    Ok(self.builder.fadd(lhs, rhs))
                } else {
                    Ok(self.builder.iadd(lhs, rhs))
                }
            }
            mir::BinOp::Sub | mir::BinOp::SubWithOverflow | mir::BinOp::SubUnchecked => {
                if is_fp {
                    Ok(self.builder.fsub(lhs, rhs))
                } else {
                    Ok(self.builder.isub(lhs, rhs))
                }
            }
            mir::BinOp::Mul | mir::BinOp::MulWithOverflow | mir::BinOp::MulUnchecked => {
                if is_fp {
                    Ok(self.builder.fmul(lhs, rhs))
                } else {
                    Ok(self.builder.imul(lhs, rhs))
                }
            }
            mir::BinOp::Div => {
                if is_fp {
                    Ok(self.builder.fdiv(lhs, rhs))
                } else {
                    let r = if signed {
                        self.builder.sdiv(lhs, rhs)
                    } else {
                        self.builder.udiv(lhs, rhs)
                    };
                    Ok(r)
                }
            }
            mir::BinOp::Rem => {
                let r = if signed {
                    self.builder.srem(lhs, rhs)
                } else {
                    self.builder.urem(lhs, rhs)
                };
                Ok(r)
            }
            mir::BinOp::BitAnd => Ok(self.builder.band(lhs, rhs)),
            mir::BinOp::BitOr => Ok(self.builder.bor(lhs, rhs)),
            mir::BinOp::BitXor => Ok(self.builder.bxor(lhs, rhs)),
            mir::BinOp::Shl | mir::BinOp::ShlUnchecked => {
                let count = super::integer::shift_count(
                    &mut self.builder,
                    lhs,
                    rhs,
                    op == mir::BinOp::ShlUnchecked,
                );
                Ok(self.builder.ishl(lhs, count))
            }
            mir::BinOp::Shr | mir::BinOp::ShrUnchecked => {
                // 有符号 >> 是算术右移，无符号 >> 是逻辑右移
                let count = super::integer::shift_count(
                    &mut self.builder,
                    lhs,
                    rhs,
                    op == mir::BinOp::ShrUnchecked,
                );
                let r = if signed {
                    self.builder.sshr(lhs, count)
                } else {
                    self.builder.ushr(lhs, count)
                };
                Ok(r)
            }
            mir::BinOp::Offset => {
                // ptr.offset(count)：字节偏移 = count * size_of::<T>()（ZST noop）
                let pointee = op1_ty.builtin_deref(true).ok_or_else(|| {
                    ForgeError::Message(format!("Offset requires a pointer, got {op1_ty}"))
                })?;
                let elem_size = self.type_layout(pointee)?.size.bytes();
                if elem_size == 0 {
                    Ok(lhs)
                } else {
                    // MIR Offset 的 rhs 是目标 isize；缩放也留在该整数类型内，
                    // 最终用 GEP 表达地址运算，禁止将指针作为整数加法操作数。
                    let index_ty = self.builder.value_type(rhs).expect("Offset index type");
                    let bytes = if elem_size == 1 {
                        rhs
                    } else {
                        let sz = self.builder.const_int(elem_size, index_ty);
                        self.builder.imul(rhs, sz)
                    };
                    Ok(self.builder.gep(lhs, &[bytes], TypeId::I8))
                }
            }
            mir::BinOp::Eq => {
                // 浮点相等必须走 fcmp（ucomisd），icmp 只支持整数
                if is_fp {
                    Ok(self.builder.fcmp(FloatCC::Oeq, lhs, rhs))
                } else {
                    Ok(self.builder.icmp(IntCC::Eq, lhs, rhs))
                }
            }
            mir::BinOp::Ne => {
                if is_fp {
                    // v27 M5 缺陷（NaN 比较）：Rust 的 `!=` 是**无序不等**（`Une`）——
                    // 任一侧是 NaN 都必须返回 **true**。原来映射成 `One`（有序不等）⇒
                    // `NaN != 1.0` 返回 false。实测（位掩码探针）：其余五种比较都对，
                    // 只有 `!=` 在 NaN 上错，正是这一处。
                    Ok(self.builder.fcmp(FloatCC::Une, lhs, rhs))
                } else {
                    Ok(self.builder.icmp(IntCC::Ne, lhs, rhs))
                }
            }
            mir::BinOp::Lt => {
                if is_fp {
                    Ok(self.builder.fcmp(FloatCC::Olt, lhs, rhs))
                } else if signed {
                    Ok(self.builder.icmp(IntCC::Slt, lhs, rhs))
                } else {
                    Ok(self.builder.icmp(IntCC::Ult, lhs, rhs))
                }
            }
            mir::BinOp::Le => {
                if is_fp {
                    Ok(self.builder.fcmp(FloatCC::Ole, lhs, rhs))
                } else if signed {
                    Ok(self.builder.icmp(IntCC::Sle, lhs, rhs))
                } else {
                    Ok(self.builder.icmp(IntCC::Ule, lhs, rhs))
                }
            }
            mir::BinOp::Gt => {
                if is_fp {
                    Ok(self.builder.fcmp(FloatCC::Ogt, lhs, rhs))
                } else if signed {
                    Ok(self.builder.icmp(IntCC::Sgt, lhs, rhs))
                } else {
                    Ok(self.builder.icmp(IntCC::Ugt, lhs, rhs))
                }
            }
            mir::BinOp::Ge => {
                if is_fp {
                    Ok(self.builder.fcmp(FloatCC::Oge, lhs, rhs))
                } else if signed {
                    Ok(self.builder.icmp(IntCC::Sge, lhs, rhs))
                } else {
                    Ok(self.builder.icmp(IntCC::Uge, lhs, rhs))
                }
            }
            mir::BinOp::Cmp => {
                // 三路比较（rustc 2026 新增 `BinOp::Cmp`，`Ord::cmp` 直接用它）：
                // 结果 `core::cmp::Ordering` 是 `#[repr(i8)]` 枚举
                //（Less=-1 / Equal=0 / Greater=1）——嵌套 select 合成。
                // 浮点三路比较语义特殊（NaN 的 total order），fail-closed。
                if is_fp {
                    return Err(ForgeError::Message(
                        "unsupported floating-point Cmp (three-way compare)".to_string(),
                    ));
                }
                let (lt_cc, gt_cc) = if signed {
                    (IntCC::Slt, IntCC::Sgt)
                } else {
                    (IntCC::Ult, IntCC::Ugt)
                };
                let is_lt = self.builder.icmp(lt_cc, lhs, rhs);
                let is_gt = self.builder.icmp(gt_cc, lhs, rhs);
                // i8 来自 Rust Ordering 的表示，不是目标 CSEL 寄存器宽度。
                let neg = self.builder.const_int(-1i128, TypeId::I8);
                let zero = self.builder.const_int(0i128, TypeId::I8);
                let one = self.builder.const_int(1i128, TypeId::I8);
                let pos = self.builder.select(is_gt, one, zero);
                Ok(self.builder.select(is_lt, neg, pos))
            }
        }
    }
    pub(crate) fn lower_unary_op(
        &mut self,
        op: mir::UnOp,
        val: Value,
        is_bool: bool,
    ) -> Result<Value, ForgeError> {
        match op {
            mir::UnOp::Not => {
                // bool 的 ! 是翻转 0/1（bnot 会产生 -1，作为真值判定会出错）
                if is_bool {
                    let zero = self.builder.const_int(0, TypeId::BOOL);
                    Ok(self.builder.icmp(IntCC::Eq, val, zero))
                } else {
                    Ok(self.builder.bnot(val))
                }
            }
            mir::UnOp::Neg => {
                let ty = self.builder.value_type(val).expect("negation operand type");
                if self.builder.type_ctx().is_float(ty) {
                    // Fneg 保留负零与 NaN 位语义，不能用整数减法或 +0.0 - x 替代。
                    Ok(self.builder.fneg(val))
                } else {
                    let zero = self.builder.const_int(0, ty);
                    Ok(self.builder.isub(zero, val))
                }
            }
            mir::UnOp::PtrMetadata => {
                // 指针元数据：thin 指针的 metadata 为空（值无关紧要，恒 0）
                Ok(self.builder.const_int(0, TypeId::I64))
            }
        }
    }
    /// MIR Cast 与 intrinsic Call 共用完整对象位复制，支持常量、聚合和向量。
    /// 操作数的值表示可能是地址；先物化为对象，禁止把存储地址当作内容重解释。
    /// 两端大小来自 rustc 目标布局，字节复制不读取padding之外或扩大末次访问。
    pub(super) fn transmute_operand(
        &mut self,
        destination: Value,
        operand: &Operand<'tcx>,
        target: Ty<'tcx>,
    ) -> Result<(), ForgeError> {
        let source = operand.ty(&self.body.local_decls, self.tcx);
        let source_size = self.type_layout(source)?.size;
        let target_size = self.type_layout(target)?.size;
        if source_size != target_size {
            return Err(ForgeError::Message(format!(
                "transmute object size mismatch: {source} ({source_size:?}) to {target} ({target_size:?})",
            )));
        }
        let size = u32::try_from(source_size.bytes())
            .map_err(|_| ForgeError::Message("transmute object exceeds copy range".into()))?;
        if size == 0 {
            return Ok(());
        }
        // 同宽整数/指针标量（含指针语义聚合）的 transmute 是纯位重解释：
        // 直接 load → 按目标载体 store（PTR↔整数经 ptrtoint/inttoptr），不再
        // 经临时槽 + copy 运行时；也保证槽只有一种访问类型供 mem2reg 提升。
        if !matches!(operand, Operand::RuntimeChecks(_))
            && let (Some(_), Some(target_ty)) = (
                self.int_ptr_scalar_ty(source)?,
                self.int_ptr_scalar_ty(target)?,
            )
        {
            let value = self.lower_operand(operand)?;
            self.store_repr(value, destination, target_ty, target);
            return Ok(());
        }
        // 独立槽同时处理源/目的地重叠：先取完整源，再写目的地，不发生交错覆盖。
        let storage = self.operand_temp(source)?;
        self.store_operand(storage, operand)?;
        self.copy_bytes(destination, storage, u64::from(size))?;
        Ok(())
    }
    /// 把"整数形式的指针值"转成 IR 的 `ptr`。
    ///
    /// 原生指针已使用 PTR；尚未迁移的 ABI 载体可能仍为整数。IR 的内存地址
    /// 与间接调用目标必须显式为 PTR，不能依靠寄存器碰巧同宽来省略转换。
    pub(crate) fn ptr_operand(&mut self, v: Value) -> Value {
        if self.builder.value_type(v) == Some(TypeId::PTR) {
            v
        } else {
            self.builder.inttoptr(v, TypeId::PTR)
        }
    }
    pub(crate) fn load_ty(&mut self, addr: Value, ty: TypeId) -> Value {
        // 地址统一按 `ptr` 处理（见 `ptr_operand` 的说明）。
        let addr = self.ptr_operand(addr);
        if ty == TypeId::BOOL {
            // WA-22：访存严格是一字节，SSA 内再恢复 i1。
            return super::storage::load_bool(&mut self.builder, addr);
        }
        if ty.is_float() {
            self.builder.fload(addr, ty)
        } else {
            self.builder.load(addr, ty)
        }
    }
    pub(crate) fn store_ty(&mut self, val: Value, addr: Value, ty: TypeId) {
        // **零尺寸类型（ZST）不产生 Store**（v27 M6-116）：`()` 等类型 `map_type` 给
        // VOID，`lower_operand` 会造出 `Iconst ty=VOID`，随后 Store 拿着一个 bits=0
        // 的值找规则 ⇒ `Store no matching rule`。ZST 没有内存表示，写它也没有语义。
        if ty == TypeId::VOID {
            return;
        }
        // 地址统一按 `ptr` 处理（见 `ptr_operand` 的说明）。
        let addr = self.ptr_operand(addr);
        if ty == TypeId::BOOL {
            super::storage::store_bool(&mut self.builder, val, addr);
        } else if ty.is_float() {
            self.builder.fstore(val, addr)
        } else {
            // Direct 聚合返回值仍可能使用 PTR ABI 载体；Store 的宽度由值类型
            // 决定，必须先恢复目标内存类型，否则窄局部槽会被整指针宽写穿。
            let val = if ty == TypeId::PTR {
                self.ptr_operand(val)
            } else if ty.is_int() && self.builder.value_type(val) != Some(ty) {
                self.pair_integer_value(val, ty)
            } else {
                val
            };
            self.builder.store(val, addr)
        }
    }
}
