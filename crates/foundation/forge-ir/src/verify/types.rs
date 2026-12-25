use super::*;

impl Verifier {
    pub(super) fn check_operand_counts(&mut self, dfg: &DataFlowGraph) {
        for (inst, instruction) in dfg.insts() {
            let expected = instruction.opcode.expected_operand_count();
            let found = instruction.operands.len();
            if expected > 0 && found != expected {
                // Skip variable-count opcodes (Call, CallIndirect, GEP,
                // Vbroadcast, Vconcat — 后两者 expected_operand_count 返回 0 占位)
                match instruction.opcode {
                    Opcode::Call
                    | Opcode::CallIndirect
                    | Opcode::GetElementPtr
                    | Opcode::Vbroadcast
                    | Opcode::Vconcat => continue,
                    _ => {}
                }
                self.errors.push(VerifyError::OperandCountMismatch {
                    inst,
                    opcode: instruction.opcode.mnemonic().to_string(),
                    expected,
                    found,
                });
            }
        }
    }

    pub(super) fn check_types(&mut self, dfg: &DataFlowGraph, types: Option<&TypeStore>) {
        // Collect all defined values
        let mut defined: SecondaryMap<Value, TypeId> = SecondaryMap::new();
        for (v, vd) in dfg.values() {
            defined.insert(v, vd.ty);
        }

        for (inst, instruction) in dfg.insts() {
            // Check that instruction results have types
            for &result in &instruction.results {
                if !defined.contains_key(result) {
                    self.errors.push(VerifyError::UndefinedValue {
                        value: result,
                        user: inst,
                        block: instruction.block,
                    });
                }
            }

            // Operand type consistency for binary ops
            self.check_operand_types(inst, instruction, &defined, types);

            // Overflow arithmetic: results[1] must be bool (i1)
            if matches!(
                instruction.opcode,
                Opcode::SaddOverflow
                    | Opcode::UaddOverflow
                    | Opcode::SsubOverflow
                    | Opcode::UsubOverflow
                    | Opcode::SmulOverflow
                    | Opcode::UmulOverflow
            ) && instruction.results.len() >= 2
                && let Some(&ty) = defined.get(instruction.results[1])
                && ty != self.bool_ty()
            {
                self.errors.push(VerifyError::TypeMismatch {
                    inst,
                    expected: "bool (overflow flag)".to_string(),
                    found: format!("t{}", ty.0),
                });
            }

            // IsNull/IsNotNull result must be bool
            if matches!(instruction.opcode, Opcode::IsNull | Opcode::IsNotNull) {
                for &r in &instruction.results {
                    if let Some(&ty) = defined.get(r)
                        && ty != self.bool_ty()
                    {
                        self.errors.push(VerifyError::TypeMismatch {
                            inst,
                            expected: "bool".to_string(),
                            found: format!("t{}", ty.0),
                        });
                    }
                }
            }
        }
        // NOTE: Branch condition type check is intentionally lenient —
        // the builder may use integer values as branch conditions.
    }

    /// Check that operand types are consistent for binary/ternary ops.
    pub(super) fn check_operand_types(
        &mut self,
        inst: Inst,
        instruction: &crate::ir::dfg::Instruction,
        defined: &SecondaryMap<Value, TypeId>,
        types: Option<&TypeStore>,
    ) {
        let op = &instruction.opcode;
        // 逐指令类型规则**族**声明在 `ops.toml`（`type_rule`），这里按族分派——
        // 不是"每个 opcode 一条手写 if"。穷举 match（无 `_` 臂）：新增族名会让
        // 这里编译失败，写成未实现的族名则构建期就报错（双向 fail-closed）。
        let mismatch = |this: &mut Self, inst: Inst, expected: String, found: String| {
            // 诊断里带上**这条指令本身**：只有 `Inst(206)` + 两个类型号时，
            // 排查基本靠猜（v27 M5/M6 两次踩过）。opcode + 操作数个数足以定位。
            this.errors.push(VerifyError::TypeMismatch {
                inst,
                expected: format!(
                    "{op:?}（{} 个操作数）：{expected}",
                    instruction.operands.len()
                ),
                found,
            });
        };
        match op.type_rule() {
            TypeRule::None => {}
            TypeRule::BinopSame
            | TypeRule::IntUnary
            | TypeRule::IntShift
            | TypeRule::ByteReverse
            | TypeRule::BinopPtrOff
            | TypeRule::Same3
            | TypeRule::CmpInt
            | TypeRule::CmpFloat
            | TypeRule::Select => {
                // 形状规则只有一份实现（`type_rules::check_shape`）：
                // verifier 在这里把违规翻成带指令上下文的诊断，builder 在
                // `emit_with_mem` 里用同一函数做 debug 断言。
                let operand_tys: Vec<Option<TypeId>> = instruction
                    .operands
                    .iter()
                    .map(|v| defined.get(*v).copied())
                    .collect();
                let result_ty = instruction
                    .results
                    .first()
                    .and_then(|v| defined.get(*v))
                    .copied();
                let violations =
                    crate::ir::type_rules::check_shape(*op, &operand_tys, result_ty, &types);
                for v in violations {
                    use crate::ir::type_rules::ShapeViolation as SV;
                    match v {
                        SV::IntegerRequired { found } => {
                            mismatch(self, inst, "integer".into(), format!("t{}", found.0))
                        }
                        SV::WholeBytesRequired { bits } => mismatch(
                            self,
                            inst,
                            "integer width divisible by 8".into(),
                            format!("{bits} bits"),
                        ),
                        SV::OperandTypeMismatch { expected, found } => mismatch(
                            self,
                            inst,
                            format!("t{}", expected.0),
                            // 带上**全部操作数的类型**：只有 "expected t2 / found t4" 时
                            // 分不清是"哪个操作数"错了（v27 M6 排查 const-fold 折叠出的
                            // `icmp eq i8 %x, i32 52` 时正卡在这）。
                            format!(
                                "t{}（操作数类型 {:?}）",
                                found.0,
                                operand_tys
                                    .iter()
                                    .map(|t| t.map(|t| format!("t{}", t.0)))
                                    .collect::<Vec<_>>()
                            ),
                        ),
                        SV::NotScalar { found } => {
                            mismatch(self, inst, "scalar".to_string(), format!("t{}", found.0))
                        }
                        SV::CondNotBool { .. } => {
                            self.errors.push(VerifyError::SelectCondNotBool { inst })
                        }
                        SV::ResultTypeMismatch { expected, found } => mismatch(
                            self,
                            inst,
                            format!("t{}", expected.0),
                            format!("t{}", found.0),
                        ),
                        SV::CompareClass { want_int } => {
                            if want_int {
                                self.errors.push(VerifyError::IcmpOperandNotInt { inst });
                            } else {
                                self.errors.push(VerifyError::FcmpOperandNotFloat { inst });
                            }
                        }
                        SV::CompareResult { expected, found } => mismatch(
                            self,
                            inst,
                            format!("i1 predicate with shape {expected:?}"),
                            format!("t{}", found.0),
                        ),
                    }
                }
            }
            TypeRule::CmpxchgPair => {
                // cmp（operands[1]）与 new（operands[2]）同类型（opaque-ptr-cmpxchg）
                if instruction.operands.len() >= 3 {
                    let t1 = defined.get(instruction.operands[1]);
                    let t2 = defined.get(instruction.operands[2]);
                    if let (Some(&a), Some(&b)) = (t1, t2)
                        && a != b
                    {
                        mismatch(self, inst, format!("t{}", a.0), format!("t{}", b.0));
                    }
                }
            }
            TypeRule::Convert => self.check_conversion(inst, instruction, defined, types),
            TypeRule::Load => {
                if let Some(&addr_ty) = instruction.operands.first().and_then(|v| defined.get(*v))
                    && !Self::is_pointer_ty(types, addr_ty)
                {
                    self.errors.push(VerifyError::LoadAddrNotPointer { inst });
                }
                // load 结果类型必须有大小（opaque/metadata 等占位类型——LLVM 拒绝）
                if let Some(rt) = instruction.results.first().and_then(|v| defined.get(*v))
                    && let Some(store) = types
                    && store.size_bytes(*rt) == 0
                {
                    mismatch(
                        self,
                        inst,
                        "loadable type with nonzero size".into(),
                        format!("type {rt:?} has no size (opaque/placeholder)"),
                    );
                }
            }
            TypeRule::Store => {
                if instruction.operands.len() >= 2
                    && let Some(&addr_ty) =
                        instruction.operands.get(1).and_then(|v| defined.get(*v))
                    && !Self::is_pointer_ty(types, addr_ty)
                {
                    self.errors.push(VerifyError::StoreAddrNotPointer { inst });
                }
            }
            TypeRule::Call | TypeRule::CallIndirect => {
                if instruction.call.is_none() {
                    self.errors.push(VerifyError::CallInvalidTarget {
                        inst,
                        detail: "missing CallSite".into(),
                    });
                }
                // **直接调用（`Call`）的被调方在立即数通道**（`Immediate::Func`），
                // 操作数只有实参——所以"至少 1 个操作数"这条检查对零参数调用是**错的**。
                // v27 M6 实测：`-C opt-level=2` 下 `pick()`（无参）被优化管线校验时
                // 报 `CallInvalidTarget { detail: "no callee operand" }`；debug 构建
                // 不跑优化 ⇒ 之前一直没暴露。
                // `CallIndirect` 才是"首操作数 = 函数指针"。
                if op.type_rule() == TypeRule::Call {
                    let has_func_imm = instruction
                        .immediates
                        .iter()
                        .any(|i| matches!(i, crate::ir::immediate::Immediate::Func(_)));
                    if !has_func_imm {
                        self.errors.push(VerifyError::CallInvalidTarget {
                            inst,
                            detail: "no callee immediate (`Immediate::Func`)".to_string(),
                        });
                    }
                } else if instruction.operands.is_empty() {
                    self.errors.push(VerifyError::CallInvalidTarget {
                        inst,
                        detail: "no callee operand".to_string(),
                    });
                } else if let Some(&callee_ty) = defined.get(instruction.operands[0])
                    && !Self::is_pointer_ty(types, callee_ty)
                {
                    self.errors.push(VerifyError::CallInvalidTarget {
                        inst,
                        detail: "call_indirect callee must be a pointer".to_string(),
                    });
                }
            }
        }
    }

    /// 转换指令的类型规则（源/目标类 + 位宽关系）——事实来自 `ops.toml` 的
    /// `convert` 表（`OpcodeInfo.convert`），这里只有一份实现。
    pub(super) fn check_conversion(
        &mut self,
        inst: Inst,
        instruction: &crate::ir::dfg::Instruction,
        defined: &SecondaryMap<Value, TypeId>,
        types: Option<&TypeStore>,
    ) {
        let Some(rule) = instruction.opcode.info().convert else {
            // 生成期保证 `type_rule == Convert` ⇔ 有 convert 表；这里防御性返回，
            // 不 panic（公开 API 不 panic 的同一原则）。
            debug_assert!(false, "Convert 族缺少 convert 事实表");
            return;
        };
        let Some(&src_ty) = instruction.operands.first().and_then(|v| defined.get(*v)) else {
            return;
        };
        let Some(&dst_ty) = instruction.results.first().and_then(|v| defined.get(*v)) else {
            return;
        };
        // 类别：`Any` 不限制；`Vector` 只在能确认是向量时才判否（保持既有行为）
        //
        // **指针要先判**：内建 `TypeId::is_int()` 把 `TypeId::PTR` 也算作整数
        //（"指针在分类上也是整数"），若先判 int，`inttoptr`/`ptrtoint` 的
        // ptr 侧永远被归成 `Int` ⇒ 这两条转换规则的类检查**恒失败**
        //（v27 M5 排查 `__rust_realloc` 时实测：`dst=Some(Int)/要求 Ptr`）。
        // 有类型表时类别也必须查表：动态 i3/i24 与自定义浮点并非内建 TypeId，
        // 只查询其位宽而仍按内建 ID 分类，会把合法转换误报为未知类别。
        let class_of = |ty: TypeId| -> Option<TypeClass> {
            if Self::is_pointer_ty(types, ty) {
                Some(TypeClass::Ptr)
            } else if types.map_or_else(|| ty.is_int(), |store| store.is_int(ty)) {
                Some(TypeClass::Int)
            } else if types.map_or_else(|| ty.is_float(), |store| store.is_float(ty)) {
                Some(TypeClass::Float)
            } else if types.map(|store| store.is_vector(ty)).unwrap_or(false) {
                Some(TypeClass::Vector)
            } else {
                None
            }
        };
        let class_matches = |want: TypeClass, ty: TypeId, rule: &ConvertRule| -> bool {
            if want == TypeClass::Any {
                return true;
            }
            // Vbitcast（EqualTotalBits）在既有实现里只在两侧都是向量时比较总位宽，
            // 非向量不报错——因此这里对"未知类别"也放行，由位宽规则决定是否检查。
            let known = class_of(ty);
            if known.is_none() && rule.width == WidthRule::EqualTotalBits {
                return true;
            }
            known == Some(want)
        };
        let src_ok = class_matches(rule.src, src_ty, &rule);
        let dst_ok = class_matches(rule.dst, dst_ty, &rule);
        // 标量位宽：有 ctx 就问 store（**指针宽度按 DataLayout**、动态整数位宽
        // 也能答）；没有 ctx 时退到内建标量表。两者都给不出（非标量）→ 0——
        // 那种情形上面的类检查已经报了错，位宽比较的结果不影响诊断。
        let scalar_bits = |ty: TypeId| -> u32 {
            match types {
                Some(store) => store.scalar_bits(ty).unwrap_or(0),
                None => ty.builtin_scalar_bits().unwrap_or(0),
            }
        };
        let width_ok = match rule.width {
            WidthRule::Any => true,
            WidthRule::Widen => scalar_bits(src_ty) < scalar_bits(dst_ty),
            WidthRule::Narrow => scalar_bits(src_ty) > scalar_bits(dst_ty),
            WidthRule::EqualBytes => {
                if let Some(store) = types {
                    store.size_bytes(src_ty) == store.size_bytes(dst_ty)
                } else {
                    scalar_bits(src_ty) == scalar_bits(dst_ty)
                }
            }
            WidthRule::EqualTotalBits => {
                // 向量总位宽相同（经 TypeStore 查 len × elem bits）；非向量不比较
                let Some(store) = types else {
                    return;
                };
                let vector_bits = |ty: TypeId| match store.get(ty) {
                    TypeEntry::Vector { elem, len } => match store.get(*elem) {
                        TypeEntry::Int { bits } => Some(bits * len),
                        TypeEntry::Float { fmt } => Some(fmt.total_bits() as u32 * len),
                        _ => None,
                    },
                    _ => None,
                };
                match (vector_bits(src_ty), vector_bits(dst_ty)) {
                    (Some(s), Some(d)) => s == d,
                    _ => true,
                }
            }
        };
        if !src_ok || !dst_ok || !width_ok {
            let (expected, mut found) = conversion_expectation(&rule, src_ty, dst_ty);
            // 诊断：`found` 原本只有类型号，看不出是**哪一项**没过（类不匹配还是位宽不匹配）。
            // 这里补一句"哪一项失败"——否则只能靠猜（v27 M5 排查 `inttoptr i64→ptr` 时踩过）。
            if !src_ok || !dst_ok {
                found.push_str(&format!(
                    "（类别不匹配：src={:?}/要求 {:?}，dst={:?}/要求 {:?}）",
                    class_of(src_ty),
                    rule.src,
                    class_of(dst_ty),
                    rule.dst
                ));
            } else {
                found.push_str("（位宽不匹配）");
            }
            self.errors.push(VerifyError::ConversionBitWidthMismatch {
                inst,
                expected,
                found,
            });
        }
    }

    /// 类型是否指针（经传入的存储查 `TypeEntry::Pointer`；无类型上下文时按预设
    /// `TypeId::PTR` 判断）。用传入的 `&TypeStore` 而不是自己取锁——v3 S3 读路径纪律。
    fn is_pointer_ty(types: Option<&TypeStore>, ty: TypeId) -> bool {
        match types {
            Some(store) => matches!(store.entry_opt(ty), Some(TypeEntry::Pointer { .. })),
            None => ty == TypeId::PTR,
        }
    }

    /// 立即数/常量有效性：ConstId 可解析、extract_value/insert_value 索引越界、
    /// switch case 值重复。
    /// GEP 首个索引按完整对象步进，后续索引才进入字段或元素。
    /// struct 位置必须是 i32 常量；数组与向量的动态索引仍保留确定的元素类型。
    pub(super) fn check_gep_indices(
        &mut self,
        func: &Function,
        inst: crate::Inst,
        instruction: &Instruction,
        types: Option<&TypeStore>,
    ) {
        let Some(Immediate::Type(indexed)) = instruction.immediates.first() else {
            return;
        };
        // 用调用方传下来的存储（v3 S3 读路径纪律），不再自己取锁
        let Some(ts) = types else {
            return;
        };
        let mut cur = *indexed;
        for (k, v) in instruction.operands.iter().skip(1).enumerate() {
            if k == 0 {
                continue;
            }
            match ts.entry_opt(cur) {
                Some(TypeEntry::Struct { .. }) => {}
                Some(
                    TypeEntry::Array { elem, .. }
                    | TypeEntry::Vector { elem, .. }
                    | TypeEntry::ScalableVector { elem, .. },
                ) => {
                    cur = *elem;
                    continue;
                }
                _ => {
                    self.errors.push(VerifyError::TypeMismatch {
                        inst,
                        expected: "aggregate or vector type for further index".into(),
                        found: format!("scalar {cur:?}"),
                    });
                    return;
                }
            }
            // struct 位置：索引必须是 i32（LLVM LangRef：结构体索引仅 i32 常量）
            if let Some(ty) = func.dfg.value_type(*v)
                && ty != TypeId::I32
            {
                self.errors.push(VerifyError::TypeMismatch {
                    inst,
                    expected: "i32 struct index".into(),
                    found: format!("{ty:?}"),
                });
                return;
            }
            // 结构体只能以常量字段号推进；先查存在性，坏句柄不能导致 panic。
            // 越界访问一律报错而非 panic：`check_uses` 只记录错误不中止，
            // 因此坏 IR 仍可能走到这里（历史实现直接 `values[v.0]`/`insts[ii.0]`
            // 会 panic——公开 API 不得 panic）。
            let Some(vd) = func.dfg.value_data_opt(*v) else {
                self.errors.push(VerifyError::UndefinedValue {
                    value: *v,
                    user: inst,
                    block: func.dfg.inst_data(inst).block,
                });
                return;
            };
            let idx_const = match vd.def {
                crate::ValueDef::Inst(ii, 0) => func.dfg.inst_data_opt(ii).and_then(|di| {
                    di.immediates.first().and_then(|i| match i {
                        Immediate::Int(x) => Some(*x),
                        Immediate::Uint(x) => Some(*x as i64),
                        Immediate::Const(c) => func.constants.bits(*c).map(|v| v.bits as i64),
                        _ => None,
                    })
                }),
                _ => None,
            };
            let next = match idx_const {
                Some(c) => u32::try_from(c)
                    .ok()
                    .and_then(|index| ts.aggregate_elem_type(cur, index)),
                None => {
                    // S4.1：struct 位置非常量索引——LLVM 拒绝（LangRef：
                    // struct 索引必须是 i32 常量）
                    self.errors.push(VerifyError::TypeMismatch {
                        inst,
                        expected: "constant i32 struct index".into(),
                        found: "non-constant index".into(),
                    });
                    return;
                }
            };
            match next {
                Some(t) => cur = t,
                None => {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: "GEP struct index out of range".into(),
                    });
                    return;
                }
            }
        }
    }

    pub(super) fn check_immediates(&mut self, func: &Function, types: Option<&TypeStore>) {
        let dfg = &func.dfg;
        for (inst, instruction) in dfg.insts() {
            if instruction.opcode == Opcode::InlineAsm && instruction.immediates.len() != 2 {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "InlineAsm requires constraints and text only; use AsmBr for labels"
                        .into(),
                });
            }
            // 标签名属于字符串表；CFG 目标则始终是 Block，与目标指针和指令宽度无关。
            if instruction.opcode == Opcode::AsmBr
                && let Some(view) = dfg.term_asm_br(instruction.block)
                && let Some(store) = types
            {
                let mut names = HashSet::new();
                for (index, edge) in view.edges.iter().enumerate() {
                    let name = store.lookup_str(edge.name);
                    let valid = if view.fallthrough && index == 0 {
                        name.is_empty()
                    } else {
                        !name.is_empty() && names.insert(name)
                    };
                    if !valid {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst,
                            detail:
                                "AsmBr labels must be nonempty and unique; fallthrough is unnamed"
                                    .into(),
                        });
                    }
                }
            }
            // 比较条件 immediate（v3 S1：条件从变体载荷归一到 immediate 通道）
            // —— `Icmp`/`Fcmp` 必须恰好带一条对应类型的条件，缺/错都 fail-closed。
            if let Some(kind) = instruction.opcode.cond_kind() {
                use crate::ir::opcode::CondKind;
                let (expected, present) = match kind {
                    CondKind::IntCC => (
                        "IntCC",
                        instruction
                            .immediates
                            .iter()
                            .any(|im| im.as_int_cc().is_some()),
                    ),
                    CondKind::FloatCC => (
                        "FloatCC",
                        instruction
                            .immediates
                            .iter()
                            .any(|im| im.as_float_cc().is_some()),
                    ),
                };
                if !present {
                    // 区分"完全没给"与"给了另一类条件"，两者都是错但诊断不同
                    let other = instruction.immediates.iter().find_map(|im| {
                        match (im.as_int_cc(), im.as_float_cc()) {
                            (Some(_), _) => Some("IntCC"),
                            (_, Some(_)) => Some("FloatCC"),
                            _ => None,
                        }
                    });
                    match other {
                        Some(found) => self.errors.push(VerifyError::WrongCondImmediate {
                            inst,
                            expected,
                            found,
                        }),
                        None => self
                            .errors
                            .push(VerifyError::MissingCondImmediate { inst, expected }),
                    }
                }
            }
            // GEP struct 索引必须是 i32（LLVM LangRef：getelementptr 的结构体
            // 索引只能是 i32 常量——i64 等其他整数类型被 llvm-as 拒绝）
            if instruction.opcode == Opcode::GetElementPtr {
                self.check_gep_indices(func, inst, instruction, types);
            }
            // RMW 的运算决定值域：xchg 可传整数/指针/浮点，fadd/fsub 仅浮点，
            // 其余操作仅整数。不能把指针算术当作整数 RMW 偷渡。
            if instruction.opcode == Opcode::AtomicRmw
                && let Some(Immediate::Uint(op)) = instruction.immediates.first()
            {
                use crate::ir::opcode::AtomicRmwOp as R;
                let float_ops = matches!(
                    *op,
                    o if o == R::Fadd as u64 || o == R::Fsub as u64
                );
                if let Some(&val_ty) = instruction.operands.get(1)
                    && let Some(ty) = dfg.value_type(val_ty)
                    && let Some(store) = types
                {
                    let mismatch = if *op == R::Xchg as u64 {
                        !(store.is_int(ty) || store.is_float(ty) || store.is_ptr(ty))
                    } else if float_ops {
                        !store.is_float(ty)
                    } else {
                        !store.is_int(ty)
                    };
                    if mismatch {
                        self.errors.push(VerifyError::TypeMismatch {
                            inst,
                            expected: format!(
                                "{} value",
                                if float_ops { "float" } else { "integer" }
                            ),
                            found: format!("t{}", ty.0),
                        });
                    }
                }
            }
            if instruction.opcode == Opcode::OutgoingArgAddr {
                let valid = instruction.operands.is_empty()
                    && matches!(instruction.immediates.as_slice(), [Immediate::Uint(n)] if *n <= u64::from(u32::MAX))
                    && instruction.results.len() == 1
                    && func.dfg.value_type(instruction.results[0]) == Some(TypeId::PTR);
                if !valid {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: "outgoing_arg_addr requires no operands, one u32 byte-count Uint and one PTR result".into(),
                    });
                }
            }
            if instruction.opcode == Opcode::TlsAddr
                && let Err(detail) = crate::TlsAddress::decode_inst(instruction, dfg)
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: detail.into(),
                });
            }
            if instruction.opcode == Opcode::ShuffleVector
                && let Some(types) = types
                && let Err(detail) = crate::VectorShuffle::decode_inst(instruction, dfg, types)
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: detail.into(),
                });
            }
            if instruction.opcode == Opcode::Alloca {
                let valid = instruction.operands.is_empty()
                    && instruction.results.len() == 1
                    && func.dfg.value_type(instruction.results[0]) == Some(TypeId::PTR);
                let detail = crate::AllocaInfo::decode(&instruction.immediates)
                    .err()
                    .or_else(|| {
                        (!valid).then_some("alloca requires no operands and one PTR result")
                    });
                if let Some(detail) = detail {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: detail.into(),
                    });
                }
            }
            // 解码、类型与对齐共同构成原子契约；不能接受“有 atomic 标志”的普通访存。
            match instruction.atomic_info() {
                Err(detail) => self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: detail.into(),
                }),
                Ok(None) => {
                    if instruction.flags.contains(crate::InstFlags::ATOMIC) {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst,
                            detail: "atomic flag requires an explicit atomic opcode".into(),
                        });
                    }
                }
                Ok(Some(info)) => {
                    if !(instruction.mem_flags - crate::ir::mem_flags::MemFlags::VOLATILE)
                        .is_empty()
                    {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst, detail: "atomic memory flags permit only volatile; ordering, scope and alignment are explicit".into(),
                        });
                    }
                    if let Some(align) = info.align {
                        let (address, value) = match instruction.opcode {
                            Opcode::AtomicLoad => {
                                (instruction.operands.first(), instruction.results.first())
                            }
                            Opcode::AtomicStore => {
                                (instruction.operands.get(1), instruction.operands.first())
                            }
                            _ => (instruction.operands.first(), instruction.operands.get(1)),
                        };
                        if let Some(address_ty) = address.and_then(|v| dfg.value_type(*v))
                            && !Self::is_pointer_ty(types, address_ty)
                        {
                            self.errors.push(VerifyError::LoadAddrNotPointer { inst });
                        }
                        if let (Some(store), Some(ty)) =
                            (types, value.and_then(|v| dfg.value_type(*v)))
                        {
                            let bytes = store.size_bytes(ty);
                            let valid_type = match store.get(ty) {
                                TypeEntry::Int { bits } => *bits >= 8 && bits.is_power_of_two(),
                                TypeEntry::Pointer { .. } => true,
                                TypeEntry::Float { .. } => matches!(
                                    instruction.opcode,
                                    Opcode::AtomicLoad | Opcode::AtomicStore | Opcode::AtomicRmw
                                ),
                                _ => false,
                            };
                            if !valid_type || !bytes.is_power_of_two() || align < bytes {
                                self.errors.push(VerifyError::TypeMismatch {
                                    inst, expected: "atomic scalar with power-of-two byte size and alignment >= size".into(),
                                    found: format!("{ty:?}, size={bytes}, align={align}"),
                                });
                            }
                            if matches!(instruction.opcode, Opcode::Cmpxchg | Opcode::AtomicRmw)
                                && instruction.results.first().and_then(|v| dfg.value_type(*v))
                                    != Some(ty)
                            {
                                self.errors.push(VerifyError::TypeMismatch {
                                    inst,
                                    expected: format!("{ty:?}"),
                                    found: "atomic result differs from value type".into(),
                                });
                            }
                        }
                    }
                }
            }
            // 算术标志合法性：nsw/nuw 仅 add/sub/mul/shl；exact 仅 udiv/sdiv/lshr/ashr
            //（LLVM：`add nsw i32 %a, i32 %b` / `udiv exact i32 %a, i32 %b`）
            if instruction
                .flags
                .intersects(crate::InstFlags::NSW | crate::InstFlags::NUW)
                && !matches!(
                    instruction.opcode,
                    Opcode::Iadd
                        | Opcode::Isub
                        | Opcode::Imul
                        | Opcode::Ishl
                        | Opcode::Vadd
                        | Opcode::Vsub
                        | Opcode::Vmul
                )
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "nsw/nuw only valid on add/sub/mul/shl".to_string(),
                });
            }
            if instruction.flags.contains(crate::InstFlags::EXACT)
                && !matches!(
                    instruction.opcode,
                    Opcode::Udiv | Opcode::Sdiv | Opcode::Ushr | Opcode::Sshr | Opcode::Vdiv
                )
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "exact only valid on udiv/sdiv/lshr/ashr".to_string(),
                });
            }
            // fast-math 标志仅浮点运算指令（LLVM：`fmul fast float %a, %b`）
            if instruction.flags.intersects(crate::InstFlags::FMF_FAST)
                && !matches!(
                    instruction.opcode,
                    Opcode::Fadd
                        | Opcode::Fsub
                        | Opcode::Fmul
                        | Opcode::Fdiv
                        | Opcode::Frem
                        | Opcode::Fsqrt
                        | Opcode::Fma
                        | Opcode::Fmin
                        | Opcode::Fmax
                        | Opcode::Fneg
                        | Opcode::Vadd
                        | Opcode::Vsub
                        | Opcode::Vmul
                        | Opcode::Vdiv
                        | Opcode::Fcopysign
                )
            {
                self.errors.push(VerifyError::InvalidImmediate {
                    inst,
                    detail: "fast-math flags only valid on float arithmetic".to_string(),
                });
            }
            // ConstId 有效性（跨 tag 池解析）
            for imm in &instruction.immediates {
                if let Immediate::Const(cid) = imm {
                    let valid = func.constants.get(*cid).is_some();
                    if !valid {
                        self.errors.push(VerifyError::InvalidImmediate {
                            inst,
                            detail: format!("invalid ConstId {}", cid),
                        });
                    }
                }
            }
            // vconst：常量池字节长度必须等于向量类型大小（lane 数量与类型匹配，
            // 防止 lane 缺失/多余导致降级错位）
            if instruction.opcode == Opcode::Vconst
                && let Some(Immediate::Const(cid)) = instruction.immediates.first()
                && let Some(&r) = instruction.results.first()
                && let Some(ty) = dfg.value_type(r)
                && let Some(store) = types
            {
                let expected = store.size_bytes(ty) as usize;
                if let Some(data) = func.constants.vector(*cid)
                    && data.len() != expected
                {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: format!(
                            "vconst data size {} != vector type size {expected}",
                            data.len()
                        ),
                    });
                }
            }
            // extract_value/insert_value 索引越界（聚合类型字段数）
            // agg 类型来源：普通路径取操作数类型；聚合常量路径取 immediates[2]=Type
            if matches!(
                instruction.opcode,
                Opcode::ExtractValue | Opcode::InsertValue
            ) && let Some(Immediate::Uint(idx)) = instruction.immediates.first()
                && let Some(agg_ty) = instruction
                    .operands
                    .first()
                    .and_then(|v| dfg.value_type(*v))
                    .or_else(|| match instruction.immediates.get(2) {
                        Some(Immediate::Type(t)) => Some(*t),
                        _ => None,
                    })
            {
                let field_count = if let Some(store) = types {
                    match store.get(agg_ty) {
                        TypeEntry::Struct { fields, .. } => Some(fields.len() as u64),
                        TypeEntry::Array { len, .. } => Some(*len),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(n) = field_count
                    && *idx >= n
                {
                    self.errors.push(VerifyError::InvalidImmediate {
                        inst,
                        detail: format!(
                            "extract/insert index {} out of bounds ({} fields)",
                            idx, n
                        ),
                    });
                }
            }
            // insert_value 值类型匹配（LLVM：插入值类型 = 目标字段类型）
            if instruction.opcode == Opcode::InsertValue
                && let Some(&val) = instruction.operands.get(1)
                && let Some(val_ty) = dfg.value_type(val)
                && let Some(agg_ty) = instruction
                    .operands
                    .first()
                    .and_then(|v| dfg.value_type(*v))
                    .or_else(|| match instruction.immediates.get(2) {
                        Some(Immediate::Type(t)) => Some(*t),
                        _ => None,
                    })
                && let Some(Immediate::Uint(idx)) = instruction.immediates.first()
                && let Some(store) = types
            {
                let field_ty = match store.get(agg_ty) {
                    TypeEntry::Struct { fields, .. } => fields.get(*idx as usize).map(|f| f.ty),
                    TypeEntry::Array { elem, .. } => Some(*elem),
                    _ => None,
                };
                if let Some(ft) = field_ty
                    && ft != val_ty
                {
                    self.errors.push(VerifyError::TypeMismatch {
                        inst,
                        expected: format!("t{}", ft.0),
                        found: format!("t{}", val_ty.0),
                    });
                }
            }
        }
        // switch case 值重复
        for (block, _bd) in dfg.blocks() {
            if let Some(view) = dfg.term_switch(block) {
                let mut seen: HashSet<i64> = HashSet::new();
                for case in &view.cases {
                    if !seen.insert(case.value) {
                        self.errors.push(VerifyError::InvalidImmediate {
                            // 终结符是指令（S4 主体）：诊断点名那条 `switch` 指令，
                            // 不再伪造 `Inst(u32::MAX)`。
                            inst: dfg
                                .block_terminator(block)
                                .expect("switch 投影命中 ⇒ 终结符指令存在"),
                            detail: format!("duplicate switch case value {}", case.value),
                        });
                    }
                }
            }
        }
    }
}
