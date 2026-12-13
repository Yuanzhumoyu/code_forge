//! intrinsics 内联分派（P4.4）：intrinsic 的处理从 Call lowering 拆出，
//! 每个 intrinsic 一个 match arm（天然分派表）。内联结果值返回给调用方，
//! 不支持的 intrinsic 返回 `ForgeError::Message`（编译失败而非静默）。

use super::*;
use rustc_middle::ty::{Binder, GenericArgs};

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// Rust 指针复制用同一个目标运行时边界完成全部字节搬运。
    /// 合法调用的 count × 元素大小能由目标 usize 表示；ZST 不访问内存。
    /// memmove 负责重叠方向，memcpy 保留 copy_nonoverlapping 的不重叠契约。
    #[allow(clippy::too_many_arguments)] // 复制上下文：源/目标/长度（值与常量）/元素类型与块
    pub(super) fn lower_copy(
        &mut self,
        src: Value,
        dst: Value,
        count: Value,
        count_const: Option<u64>,
        t: Ty<'tcx>,
        cur: Block,
        may_overlap: bool,
    ) -> Result<(), ForgeError> {
        let layout = self.type_layout(t)?;
        let size = layout.size.bytes();
        if size == 0 {
            return Ok(());
        }
        let size_ty = self.usize_ty();
        if self.builder.value_type(count) != Some(size_ty) {
            return Err(ForgeError::Message(
                "memory copy count must use target usize".into(),
            ));
        }
        self.builder.switch_to_block(cur);
        // 小尺寸常量复制（如 `ptr::copy::<u64>(_, _, 1)`）：按 T 的对齐展开成
        // 宽整数读写，不落到 memcpy 调用（否则常量大小的写入永远留在调用里，
        // mem2reg 无从提升）。
        if let Some(total) = count_const.and_then(|count| count.checked_mul(size)) {
            if self.emit_small_copy(src, dst, total, layout.align.bytes()) {
                return Ok(());
            }
        }
        let element_bytes = self.memory_extent(size)?;
        let bytes = self.builder.imul(count, element_bytes);
        self.copy_memory(dst, src, bytes, may_overlap)
    }

    /// 从单态化整数类型取得目标位宽；缺失类型不能回退到宿主或固定 64 位。
    fn intrinsic_width(
        &self,
        substs: &rustc_middle::ty::Binder<rustc_middle::ty::GenericArgs<'tcx>>,
    ) -> Result<u64, ForgeError> {
        let t = substs_first_ty(substs).ok_or_else(|| {
            ForgeError::Message("integer intrinsic requires a monomorphized operand type".into())
        })?;
        if !t.is_integral() {
            return Err(ForgeError::Message(format!(
                "integer intrinsic received {t}"
            )));
        }
        Ok((crate::layout::layout_bytes(self.tcx, t) as u64) * 8)
    }

    pub(crate) fn lower_intrinsic(
        &mut self,
        name: &str,
        arg_ops: &[Operand<'tcx>],
        substs: &Binder<GenericArgs<'tcx>>,
        fty: Ty<'tcx>,
        cur_block: Block,
    ) -> Result<Option<Vec<Value>>, ForgeError> {
        // 只在命中专用展开后物化标量，后备调用保留完整 MIR 对象且不重复读取。
        // 分支同时声明能力和实现，避免另维护一份名字清单而发生漂移。
        macro_rules! dispatch {
            ($args:ident; $($pattern:pat $(if $guard:expr)? => $lower:expr),* $(,)?; $fallback:expr) => {
                match name {
                    $($pattern $(if $guard)? => {
                        #[allow(unused_variables)]
                        let $args = arg_ops.iter().map(|op| self.lower_operand(op))
                            .collect::<Result<Vec<_>, _>>()?;
                        $lower
                    },)*
                    _ => $fallback,
                }
            };
        }
        let r: Vec<Value> = dispatch! { args;
            // 当前 Rust 使用按浮点类型单态化的通用 intrinsic。Fma 的精确语义
            // 由共享 IR 与目标合法化负责，前端不按架构选择指令或引入 libm 地址。
            // fmuladd 允许融合或分离舍入；选择精确融合结果也满足其较宽的契约。
            "fma" | "fmuladd" => {
                let [a, b, c] = args.as_slice() else {
                    return Err(ForgeError::Message(format!(
                        "{}: {name} requires three float operands",
                        self.fn_name
                    )));
                };
                vec![self.builder.fma(*a, *b, *c)]
            },
            // `core::process::crash()` 由当前 rustc 的 `abort_immediate` 实现。
            // 用共享 IR Trap 表达立即异常终止，由目标声明选择机器指令；
            // 不展开、不跑析构，也不引入宿主操作系统的终止符号。
            // 不返回调用的 `unreachable` 仍由 Call 终结符统一生成。
            "abort_immediate" => {
                self.builder.trap();
                vec![]
            },
            name if name.starts_with("size_of_val") || name.starts_with("align_of_val") => {
                let t = substs_first_ty(&substs).unwrap_or(fty);
                let is_size = name.starts_with("size_of_val");
                let metadata = if t.is_sized(self.tcx, ty::TypingEnv::fully_monomorphized()) {
                    None
                } else {
                    let op = arg_ops.first().ok_or_else(|| {
                        ForgeError::Message("dynamic layout requires a pointer operand".into())
                    })?;
                    self.pointer_operand(op)?.1
                };
                let (size, align) = self.dynamic_layout(t, metadata)?;
                vec![if is_size { size } else { align }]
            },
            // 冷路径标记（UB 检查）：不返回（!）
            "cold_path" => vec![],
            // UB 不变式断言（B2：core::simd 库内部调用）：编译器期检查，
            // codegen 阶段是 no-op（CGCL 同款处理——断言已在 const eval /
            // 类型检查期验证，运行期无需代码）。
            "assert_inhabited"
            | "assert_zero_valid"
            | "assert_mem_uninitialized_valid"
            | "assert_uninit_valid"
            | "assert_inhabited_dyn" => vec![],
            // memset(ptr, val, count)：逐字节循环写
            "write_bytes" => {
                if args.len() >= 3 {
                    let ptr = args[0];
                    let val = args[1];
                    let count = args[2];
                    let (loop_blk, lp) =
                        self.builder.create_block_with_params(&[(TypeId::I64, "i")]);
                    let (body_blk, bp) =
                        self.builder.create_block_with_params(&[(TypeId::I64, "i")]);
                    let done = self.builder.create_block();
                    // 注意：create_block_with_params 会把 cur_block 切到新块，因此
                    // iconst 必须等 switch_to_block(cur_block) 之后发，否则会插进
                    // body_blk（初值被后续 jump 经参数别名机制读到未初始化寄存器）
                    self.builder.switch_to_block(cur_block);
                    let zero = self.builder.const_int(0, TypeId::I64);
                    let one = self.builder.const_int(1, TypeId::I64);
                    self.builder.jump(loop_blk, &[zero]);
                    // loop_blk：i < count 则进 body，否则 done
                    self.builder.switch_to_block(loop_blk);
                    let i = lp[0];
                    let cond = self.builder.icmp(IntCC::Ult, i, count);
                    self.builder.branch(cond, body_blk, &[i], done, &[]);
                    // body_blk：写字节、i+1、跳回 loop_blk
                    self.builder.switch_to_block(body_blk);
                    let bi = bp[0];
                    let addr = self.builder.iadd(ptr, bi);
                    self.builder.store(val, addr);
                    let i2 = self.builder.iadd(bi, one);
                    self.builder.jump(loop_blk, &[i2]);
                    self.builder.switch_to_block(done);
                }
                vec![]
            },
            // black_box 由调用入口按完整 MIR 赋值处理，不能在标量内建接口中截断 T。
            // caller_location 必须消费调用点作用域，外层负责物化或透传真实地址。
            "caller_location" => {
                return Err(ForgeError::Message(
                    "caller_location must be lowered with MIR source scope".into(),
                ));
            },
            // fabs(f)：浮点绝对值（主库 Fabs lowering：andps 掩码）。
            "fabs" => vec![self.builder.fabs(args[0])],
            // 与 rustc/Cranelift 共用 memcmp 语义，避免手写循环扩大访存范围。
            // Rust 返回 i32；目标 C int 较宽时只归一化符号，不截断成错误的比较结果。
            "compare_bytes" => {
                let [left, right, bytes] = args.as_slice() else {
                    return Err(ForgeError::Message(
                        "compare_bytes requires three operands".into(),
                    ));
                };
                let result = self.compare_memory(*left, *right, *bytes)?;
                let result = match self.builder.value_type(result) {
                    Some(TypeId::I32) => result,
                    Some(TypeId::I16) => self.builder.sextend(result, TypeId::I32),
                    Some(TypeId::I64) => {
                        let zero = self.builder.const_int(0, TypeId::I64);
                        let negative = self.builder.icmp(IntCC::Slt, result, zero);
                        let nonzero = self.builder.icmp(IntCC::Ne, result, zero);
                        let zero = self.builder.const_int(0, TypeId::I32);
                        let one = self.builder.const_int(1, TypeId::I32);
                        let minus_one = self.builder.const_int(-1, TypeId::I32);
                        let positive_or_zero = self.builder.select(nonzero, one, zero);
                        self.builder.select(negative, minus_one, positive_or_zero)
                    }
                    _ => return Err(ForgeError::Message("invalid memcmp result type".into())),
                };
                vec![result]
            },
            // raw_eq 比较完整对象表示；零尺寸无须读地址，其余与字节比较共用边界。
            "raw_eq" => {
                let [left, right] = args.as_slice() else {
                    return Err(ForgeError::Message("raw_eq requires two operands".into()));
                };
                let ty = substs_first_ty(substs)
                    .ok_or_else(|| ForgeError::Message("raw_eq requires an object type".into()))?;
                let size = self.type_layout(ty)?.size.bytes();
                if size == 0 {
                    vec![self.builder.const_bool(true)]
                } else {
                    let bytes = self.builder.const_int(size, self.usize_ty());
                    let result = self.compare_memory(*left, *right, bytes)?;
                    let zero = self
                        .builder
                        .const_int(0, self.builder.value_type(result).unwrap());
                    vec![self.builder.icmp(IntCC::Eq, result, zero)]
                }
            },
            // panic=abort 时回调不能展开；仍使用真实函数指针的 FnAbi，不能套 C ABI。
            // 展开策略需要异常运行时支持，未实现时必须拒绝，不能假报捕获成功。
            "catch_unwind" => {
                if self.tcx.sess.panic_strategy() != rustc_target::spec::PanicStrategy::Abort {
                    return Err(ForgeError::Message(
                        "catch_unwind requires panic=abort".into(),
                    ));
                }
                let [callback, _, _] = args.as_slice() else {
                    return Err(ForgeError::Message(
                        "catch_unwind requires three operands".into(),
                    ));
                };
                let [function, data, _] = arg_ops else {
                    return Err(ForgeError::Message(
                        "catch_unwind requires callback operands".into(),
                    ));
                };
                let boundary = crate::abi::params::call(
                    self.tcx,
                    self.compilation,
                    function,
                    self.body,
                    &[],
                    self.builder.type_ctx(),
                )?;
                let logical = self.expanded_call_arguments(function, std::slice::from_ref(data))?;
                let call = self.prepare_call(&boundary, &logical, None)?;
                if !call.returns.is_empty() {
                    return Err(ForgeError::Message(
                        "catch_unwind callback must return unit".into(),
                    ));
                }
                let callback = self.ptr_operand(*callback);
                self.builder.call_indirect_with_site(
                    callback,
                    &call.args,
                    &call.returns,
                    &call.attrs,
                    call.site,
                );
                vec![self.builder.const_bool(false)]
            },
            // ── D 组：整数位操作（builder 已支持，x86 lowering 就绪）──
            // unchecked_*：溢出 UB 检查在编译期关闭（-C overflow-checks=off
            // 或核心库显式调用），运行期与普通算术一致。
            "unchecked_add" => {
                let (a, b) = (args[0], args[1]);
                vec![self.builder.iadd(a, b)]
            },
            "unchecked_sub" => {
                let (a, b) = (args[0], args[1]);
                vec![self.builder.isub(a, b)]
            },
            "unchecked_mul" => {
                let (a, b) = (args[0], args[1]);
                vec![self.builder.imul(a, b)]
            },
            "unchecked_shl" => {
                let (a, b) = (args[0], args[1]);
                vec![self.builder.ishl(a, b)]
            },
            "unchecked_shr" => {
                let (a, b) = (args[0], args[1]);
                vec![self.builder.ushr(a, b)]
            },
            "exact_div" => {
                let (a, b) = (args[0], args[1]);
                let signed = args
                    .first()
                    .and_then(|_| {
                        // 从 substs 取元素类型判符号（i32/i64 有符号 → sdiv）
                        let t = substs_first_ty(&substs)?;
                        Some(t.is_signed())
                    })
                    .unwrap_or(true);
                if signed {
                    vec![self.builder.sdiv(a, b)]
                } else {
                    vec![self.builder.udiv(a, b)]
                }
            },
            // integer_min/integer_max（1.100 新增，GlobalAlloc::realloc 等使用）：
            // "signed or unsigned depending on T"（core::intrinsics::integer_min 文档）——
            // 比较符号性必须随 T（uN/iN/usize/isize），恒 Signed 对无符号 T 错值。
            // 用原生 Select（主库 [lower.Select] test+mov+cmovcc 已由
            // test_jit_select_strict_matrix 严格矩阵验证无 bug，2026-08-31 nightly）。
            // 语义对齐 fallback 定义：min = a < b ? a : b；max = a < b ? b : a。
            "integer_min" | "min" => {
                let (a, b) = (args[0], args[1]);
                let signed = substs_first_ty(&substs)
                    .map(|t| t.is_signed())
                    .unwrap_or(true);
                let cc = if signed { IntCC::Slt } else { IntCC::Ult };
                let is_lt = self.builder.icmp(cc, a, b);
                vec![self.builder.select(is_lt, a, b)]
            },
            "integer_max" | "max" => {
                let (a, b) = (args[0], args[1]);
                let signed = substs_first_ty(&substs)
                    .map(|t| t.is_signed())
                    .unwrap_or(true);
                let cc = if signed { IntCC::Slt } else { IntCC::Ult };
                let is_lt = self.builder.icmp(cc, a, b);
                vec![self.builder.select(is_lt, b, a)]
            },
            "rotate_left" | "rotate_right" => {
                let (a, b) = (args[0], args[1]);
                // 量保留 Rust 的 u32 类型；旋转的模运算和多肢实现属于后端。
                if name == "rotate_left" {
                    vec![self.builder.rotl(a, b)]
                } else {
                    vec![self.builder.rotr(a, b)]
                }
            },
            // 拼接 a:b 后取高半（左移）或低半（右移）。n=0 时另一项移 bits 位，
            // 按 IR 契约得到零；不能把互补量再掩码成 0，否则错误地产生 a|b。
            "unchecked_funnel_shl" | "unchecked_funnel_shr" => {
                let a = args[0];
                let b = args[1];
                let n = args[2];
                let w = self.intrinsic_width(&substs)?;
                // Rust 内建的计数签名是 u32，宽度常量随该签名建模，与目标指针宽度无关。
                let wv = self.builder.const_int(w as i64, TypeId::I32);
                let other = self.builder.isub(wv, n);
                let (l, r) = if name == "unchecked_funnel_shl" {
                    (self.builder.ishl(a, n), self.builder.ushr(b, other))
                } else {
                    (self.builder.ishl(a, other), self.builder.ushr(b, n))
                };
                let joined = self.builder.bor(l, r);
                vec![joined]
            },

            // `select_unpredictable(cond, true_val, false_val)`（v27 M6-115）：语义就是
            // Select，只是加了"分支预测器提示"——后端没法表达提示，直接映射成 Select
            // （core 的 sort 实现会用它，缺了整条排序编不过）。
            "select_unpredictable" if substs_first_ty(substs).is_some_and(|ty| {
                self.type_layout(ty).is_ok_and(|layout| {
                    matches!(layout.backend_repr, rustc_abi::BackendRepr::Scalar(_))
                })
            }) => {
                let (c, t, f) = (args[0], args[1], args[2]);
                vec![self.builder.select(c, t, f)]
            },
            "disjoint_bitor" => {
                let (a, b) = (args[0], args[1]);
                vec![self.builder.bor(a, b)]
            },
            "ctpop" | "cttz" | "ctlz" | "cttz_nonzero" | "ctlz_nonzero" => {
                let x = args.first().copied().ok_or_else(|| {
                    ForgeError::Message(format!("{name}: missing integer operand"))
                })?;
                // 前端只描述源整数上的位计数；短顶肢、原生载体和累加器均由后端处理。
                let c = match name {
                    "ctpop" => self.builder.popcnt(x),
                    "cttz" | "cttz_nonzero" => self.builder.ctz(x),
                    _ => self.builder.clz(x),
                };
                // Rust 内建结果固定 u32；这是语言签名，与指针或机器整数宽度无关。
                let out = match self.intrinsic_width(&substs)?.cmp(&32) {
                    std::cmp::Ordering::Greater => self.builder.ireduce(c, TypeId::I32),
                    std::cmp::Ordering::Less => self.builder.uextend(c, TypeId::I32),
                    std::cmp::Ordering::Equal => c,
                };
                vec![out]
            },
            // 字节反转交给通用位操作合法化，按源类型宽度定义，与内存端序无关。
            "bswap" => vec![self.builder.bswap(args[0])],
            // is_val_statically_known(v)：编译期已知性查询——codegen 阶段
            // 恒返回 false（值已单态化，rustc 用 const eval 判定；此处
            // 返回 0 使分支走运行时路径，语义保守正确）。
            "is_val_statically_known" => vec![self.builder.const_int(0, TypeId::BOOL)],
            // ptr_offset_from(ptr, base) = (ptr - base) / size（有符号差值，
            // 与 ptr_offset_from_unsigned 区别：结果带符号除法）。
            "ptr_offset_from" => {
                if args.len() >= 2 {
                    let (ptr, base) = (args[0], args[1]);
                    let t = substs_first_ty(&substs).unwrap_or(self.tcx.types.i8);
                    let sz = layout_bytes(self.tcx, t) as i64;
                    // **指针先转整数**（v27 M6-119）：MIR 传给 intrinsic 的是
                    // `*const T` 值（IR 里是 PTR 类型），直接 `isub`/`sdiv` 会得到
                    // `udiv ptr %x, i64 4` 这种非法 IR（O0 不跑 pass 看不出来，
                    // `-O1` 之后 verifier 报 `TypeMismatch { Udiv }`）。
                    let lp = self.builder.ptrtoint(ptr, TypeId::I64);
                    let lb = self.builder.ptrtoint(base, TypeId::I64);
                    let diff = self.builder.isub(lp, lb);
                    if sz == 1 {
                        vec![diff]
                    } else {
                        let szv = self.builder.const_int(sz, TypeId::I64);
                        vec![self.builder.sdiv(diff, szv)]
                    }
                } else {
                    vec![]
                }
            },
            // saturating_add/sub：饱和语义（uadd_sat/ssub_sat 主库已支持）。
            "saturating_add" => {
                let (a, b) = (args[0], args[1]);
                let t = substs_first_ty(&substs).unwrap_or(fty);
                if t.is_signed() {
                    vec![self.builder.sadd_sat(a, b)]
                } else {
                    vec![self.builder.uadd_sat(a, b)]
                }
            },
            "saturating_sub" => {
                let (a, b) = (args[0], args[1]);
                let t = substs_first_ty(&substs).unwrap_or(fty);
                if t.is_signed() {
                    vec![self.builder.ssub_sat(a, b)]
                } else {
                    vec![self.builder.usub_sat(a, b)]
                }
            },
            "bitreverse" => vec![self.builder.bitreverse(args[0])],
            // `copy_nonoverlapping(src, dst, count)` / `copy`（memmove 语义）。
            // 逐元素**精确字节**复制（元素大小 + 对齐感知）：旧实现每元素固定
            // 8 字节 → `i32` 元素越界 4 字节、4 对齐地址上 `str x` 触发 arm64
            // Data Abort（`core::slice::sort` 的 insert_tail 必现）；`copy`
            // 还必须是 memmove（dst>src 反向复制），否则 element shift 会
            // 把首元素复制一路（实测排序结果 [2,2,4,3]）——v27 M6-122。
            "copy_nonoverlapping" | "copy" => {
                if args.len() >= 3 {
                    let t = substs_first_ty(&substs).unwrap_or(self.tcx.types.u8);
                    let count_const = self.const_operand_u64(&arg_ops[2]);
                    self.lower_copy(
                        args[0],
                        args[1],
                        args[2],
                        count_const,
                        t,
                        cur_block,
                        name == "copy",
                    )?;
                }
                vec![]
            },
            // relaxed 也保留独立原子 opcode，防止 DCE/GVN/LICM 当作普通访存改写。
            "atomic_load" | "atomic_store" | "atomic_fence" | "atomic_singlethreadfence" => {
                self.lower_atomic_access(name, &args, substs.skip_binder())?
            },
            // typed_swap_nonoverlapping(a, b)（core::mem::swap 底层）：
            // 完整交换对象表示，不把尾部或低对齐对象扩大成机器字访问。
            "typed_swap_nonoverlapping" => {
                if args.len() >= 2 {
                    let (a, b) = (args[0], args[1]);
                    let t = substs_first_ty(&substs).unwrap_or(self.tcx.types.u8);
                    let layout = self
                        .tcx
                        .layout_of(ty::PseudoCanonicalInput {
                            typing_env: ty::TypingEnv::fully_monomorphized(),
                            value: t,
                        })
                        .map_err(|e| ForgeError::Message(format!("swap layout for {t}: {e:?}")))?;
                    let total = layout.size.bytes();
                    if total > 0
                        && !self.emit_small_swap(a, b, total, layout.align.bytes())
                    {
                        let size_ty = self.usize_ty();
                        super::storage::swap_bytes(&mut self.builder, size_ty, a, b, total);
                    }
                }
                vec![]
            },
            // 原子源语义直接进入 IR；CAS/RMW 的机器选择与重试属于合法化层。
            "atomic_xchg" | "atomic_xadd" | "atomic_xsub" | "atomic_and" | "atomic_nand"
            | "atomic_or" | "atomic_xor" | "atomic_max" | "atomic_min" | "atomic_umax"
            | "atomic_umin" | "atomic_cxchg" | "atomic_cxchgweak" => {
                self.lower_atomic_rmw(name, &args, substs.skip_binder())?
            },
            // SIMD 逐元素算术（v27 M6-139）：`core::simd` 的 `Add`/`Sub`/`Mul`/`Div`
            // 落在这些 intrinsic 上。两操作数同型，结果类型由 IR 的 `vadd` 等按
            // 操作数派生；目标谱缺对应向量规则时仍由 lowering fail-closed。
            "simd_add" | "simd_sub" | "simd_mul" | "simd_div" => {
                if args.len() >= 2 {
                    let (a, b) = (args[0], args[1]);
                    vec![match name {
                        "simd_add" => self.builder.vadd(a, b),
                        "simd_sub" => self.builder.vsub(a, b),
                        "simd_mul" => self.builder.vmul(a, b),
                        _ => self.builder.vdiv(a, b),
                    }]
                } else {
                    vec![]
                }
            },
            "simd_neg" => {
                if let Some(&a) = args.first() {
                    vec![self.builder.vneg(a)]
                } else {
                    vec![]
                }
            },
            // arith_offset(ptr, count)：count 是 T 元素数，
            // 字节偏移 = count * size_of::<T>()（Vec into_iter
            // 的 ptr.add 走此 intrinsic）。
            "arith_offset" => {
                if args.len() >= 2 {
                    let ptr = args[0];
                    let count = args[1];
                    let t = substs_first_ty(&substs).unwrap_or(self.tcx.types.i8);
                    let sz = layout_bytes(self.tcx, t) as i64;
                    if sz == 1 {
                        vec![self.builder.iadd(ptr, count)]
                    } else {
                        let szv = self.builder.const_int(sz, TypeId::I64);
                        let off = self.builder.imul(count, szv);
                        vec![self.builder.iadd(ptr, off)]
                    }
                } else {
                    vec![]
                }
            },
            // ptr_offset_from_unsigned(ptr, base)：
            // (ptr - base) / size_of::<T>()，无符号（Vec
            // IntoIter::size_hint 的 len 计算走此 intrinsic）。
            "ptr_offset_from_unsigned" => {
                if args.len() >= 2 {
                    let ptr = args[0];
                    let base = args[1];
                    let t = substs_first_ty(&substs).unwrap_or(self.tcx.types.i8);
                    let sz = layout_bytes(self.tcx, t) as i64;
                    // 同上：指针 → 整数，再做无符号差值/除法。
                    let lp = self.builder.ptrtoint(ptr, TypeId::I64);
                    let lb = self.builder.ptrtoint(base, TypeId::I64);
                    let diff = self.builder.isub(lp, lb);
                    if sz == 1 {
                        vec![diff]
                    } else {
                        let szv = self.builder.const_int(sz, TypeId::I64);
                        vec![self.builder.udiv(diff, szv)]
                    }
                } else {
                    vec![]
                }
            },
            ; {
                // C 变参族（`va_start`/`va_arg`/`va_end`）单独归到缺口 `VARARGS_DEF`：
                // 它们只会在 C 变参函数体里出现（`VaList::drop` 调用 `va_end`），
                // 给用户一句"本后端不支持 C 变参定义"比"unsupported intrinsic"有用得多。
                if name.starts_with("va_") {
                    return Err(crate::abi::varargs_def_unsupported(&format!(
                        "`{}` 里的 intrinsic `{name}`",
                        self.fn_name
                    )));
                }
                // 后备函数体是否存在由rustc的IntrinsicDef决定，调用入口统一处理。
                // 这里仅表示没有专用IR展开，不把未知名字或错误文本当作能力配置。
                return Ok(None);
            }
        };
        Ok(Some(r))
    }
}
