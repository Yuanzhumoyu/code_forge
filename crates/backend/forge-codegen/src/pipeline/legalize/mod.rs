//! **合法化单一驱动**（v23 M6）。
//!
//! 集中管理 pass 次序、共享依赖和变化报告：
//!
//! - **定序**：`LegalizeDriver::with_aggregates` 按依赖序持有 pass；
//! - **变化报告**：每个 pass 返回 [`ChangeSet`]（IR 规模差 + sret 标记），驱动累加；
//!   `FORGE_TRACE_AGG` 打印的就是它；
//! - **幂等**：把驱动跑第二遍，合法化过的 IR 不应再产生改动 ⇒ `ChangeSet::total() == 0`
//!   （守卫见 `tests`；这也是"pass 是否无意中重复改写"的探针）。
//!
//! 8 个 `expand_*` 收成 5 个 pass：`AggStore`、`AggCall`（sret + 结果 + 实参 + 返回）、
//! `AggParam`（形参 + 大聚合值展开）、`Gep`、`Va`（`va_expand::expand_va` 由外部按
//! va 上下文调用——它需要 `VaSlots` 与 va 描述，形状与其余四个不同，留给调用点）。

pub(crate) mod abi_projection;
pub(crate) mod agg_call;
pub(crate) mod agg_param;
pub(crate) mod agg_store;
mod aggregate_flow;
mod aggregate_snapshot;
mod asm_operands;
pub(crate) mod atomic;
pub(crate) mod carriers;
pub(crate) mod classify;
pub(crate) mod common;
mod emit;
pub(crate) mod extractvalue;
mod float_convert;
mod float_fma;
mod float_materialize;
mod float_minmax;
mod float_remainder;
mod float_rounding;
pub(crate) mod gep;
pub(crate) mod insertvalue;
pub(crate) mod int_width;
pub(crate) mod integer_div;
pub(crate) mod materialize;
pub(crate) mod object_memory;
pub(crate) mod plan;
mod scalar_select;
/// 合法化批次编排（v30 M2：从 compiler 外提；只搬不改次序）。
pub(crate) mod schedule;
pub(crate) mod stack_objects;
pub(crate) mod switch_lower;
pub(crate) mod vector_scalarize;
pub(crate) mod wide_split;

use crate::IrError;
use crate::machine::target::TargetMachine;
use crate::pipeline::agg_expand::{ChangeSet, IrSize, Places};
use crate::pipeline::legalize::plan::AbiEdges;
use forge_ir::{Function, Value};

/// pass 之间的**共享可变上下文**：机器视图、约定名、聚合槽表、sret 指针。
///
/// 这几个量在 pass 之间有先后依赖（`sret_ptr` 由 `AggCall` 立起来、`agg_slots` 由多个
/// pass 陆续填充），以前是调用点上的局部变量、靠调用次序隐式传递；现在显式放进 ctx。
pub(crate) struct LegalizeCtx<'a, M: TargetMachine> {
    pub diagnostics: crate::pipeline::trace::FunctionDiagnostics,
    pub machine: &'a M,
    /// 与入口、调用点相同的请求快照，分类期间不重新读取注册目录。
    pub registry: &'a forge_abi::AbiRegistry,
    /// 已解析的调用约定名（`conv_registry::resolve` 的产物）。
    pub conv: String,
    /// 原始调用签名的变参固定前缀；与编译请求共享，不从调用者签名推断。
    pub module_sigs: Option<std::sync::Arc<forge_ir::ModuleSigs>>,
    /// 原生规则查询使用编译请求的扩展快照，不重新探测宿主。
    pub target_features: forge_isa_runtime::TargetFeatures,
    pub relocation_model: forge_isa_runtime::RelocationModel,
    pub object_format: Option<forge_isa_runtime::object::BinaryFormat>,
    /// 聚合值到对象地址的映射；对象类型保留在值自身，不由 ABI 载体反推。
    pub agg_slots: Places,
    /// 合流身份先建立，调用结果物化后再完成对象传递。
    aggregate_flow: aggregate_flow::Flow,
    /// sret 形参（宽聚合返回时由 `AggCall` 立起）。
    pub sret_ptr: Option<Value>,
    /// 显式地址物化后的 SSA 身份，与隐式新增参数的标志分开保存。
    pub entry_sret_value: Option<Value>,
    /// **ABI 边界计划**（v24 M1 Phase A 的产物）：由 `PlanPass` 只读地算出，
    /// 供 `MaterializePass` 消费。`None` = 还没跑计划相。
    pub edges: Option<AbiEdges>,
    /// 请求级整签名计划缓存；`None` = 独立测试/一次性调用。
    pub plan_cache: Option<std::sync::Arc<crate::pipeline::legalize::classify::AbiPlanCache>>,
    /// **变参展开的输入**：`(va 形状信息, 预先排布的 ABI 槽)`。
    ///
    /// 由编译入口排好（槽深度依赖前端局部槽，只有 lowering 前那次预扫算得出），
    /// 由 `Va` pass 消费——两边是同一份数据，不再各拿一半。
    pub va: Option<(
        forge_isa_runtime::machine::call_layout::VaInfo,
        crate::pipeline::va_expand::AbiSlots,
    )>,
}

impl<'a, M: TargetMachine> LegalizeCtx<'a, M> {
    pub fn new(
        machine: &'a M,
        registry: &'a forge_abi::AbiRegistry,
        conv: String,
        diagnostics: crate::pipeline::trace::FunctionDiagnostics,
    ) -> Self {
        Self {
            diagnostics,
            machine,
            registry,
            conv,
            module_sigs: None,
            target_features: Default::default(),
            relocation_model: Default::default(),
            object_format: None,
            agg_slots: Default::default(),
            aggregate_flow: Default::default(),
            sret_ptr: None,
            entry_sret_value: None,
            edges: None,
            plan_cache: None,
            va: None,
        }
    }
}

/// 标量合法化的按需可变副本：宽值、算术、选择、转换、位操作或原子 RMW 需要改写时建 clone。
///
/// 抽成函数是为了让调用点只有一行（`compiler/mod.rs` 有文件规模棘轮）。
pub(crate) fn ensure_scalar_owned<M: TargetMachine>(
    machine: &M,
    func: &Function,
    owned: &mut Option<Function>,
) {
    if owned.is_none() && needs_scalar_legalize(machine, func) {
        *owned = Some(func.clone());
    }
}

/// 宽值合法化面临"本版还覆盖不了"的宽值形态时的**唯一失败点**。
///
/// 为什么收敛成一个函数：`capability_gaps` 守卫要求**每个缺口 ID 恰好一个触发点**
///（抽不出一个失败点，说明缺口边界还没想清）。这里统一走 `WIDE_INT_SHAPE`
///（与 `forge-rustc` 的 `WIDE_INT` 是两个不同层次的决定点：那边是"前端不支持"，
/// 这边是"legalize 还搬不动这种形态"）。
pub(crate) fn wide_shape_unsupported(detail: &str) -> IrError {
    let msg = format!("宽值合法化暂不覆盖：{detail}");
    IrError::capability("WIDE_INT_SHAPE", &msg)
}

/// 该函数是否需要**标量合法化**（整数位宽补位 / 宽值载体化）。
///
/// 触发条件：需要 ABI 规划的入口、指针转换、非原生整数位宽、检查算术、选择、
/// 数值转换、位操作及移位，或需要显式重试 CFG 的原子 RMW。
///
/// CompileSession 据此创建可变副本，保证普通标量函数也能进入合法化。
pub(crate) fn needs_scalar_legalize<M: TargetMachine>(machine: &M, func: &Function) -> bool {
    // 是否落栈由完整签名和目标 ABI 决定；不能从参数个数或宿主寄存器宽度预判。
    // 所有非空入口先规划，栈值随后转成显式、有类型的 Load/Fload。
    // 入口块参数镜像签名（校验器保证），首查不取类型锁，早退路径零开销。
    if !func.dfg.block(func.entry()).params.is_empty() {
        return true;
    }
    if machine.int_widths().is_empty() {
        return true;
    }
    if float_materialize::needed(func, u32::from(machine.reg_info().value_gpr_class().bits())) {
        return true;
    }
    // 签名与向量判定共用本函数唯一的类型快照。
    let store = func.types.borrow();
    let signature = store.get_signature(func.signature);
    if vector_scalarize::needed(machine, func) {
        return true;
    }
    if signature.returns.iter().any(|ty| store.is_vector(*ty)) {
        return true;
    }
    // 宽值块参数也须拆肢，isel 不承载跨多个寄存器的单个 SSA 值。
    for (_, bd) in func.dfg.blocks() {
        if bd
            .terminator_opt()
            .is_some_and(|id| func.dfg.inst_data(id).opcode == forge_ir::Opcode::AsmBr)
        {
            return true;
        }
        for &pv in bd.param_values.iter() {
            let Some(t) = func.dfg.value_type(pv) else {
                continue;
            };
            // 向量的间接 ABI 同样需要先显式物化指针，尤其指针本身可能在栈上。
            // 只有规划后才能区分直接向量寄存器与间接对象，不能按固定 16B 预判。
            if store.is_vector(t) {
                return true;
            }
            if store.is_int(t)
                && store.scalar_bits(t).is_some_and(|bits| {
                    bits > 1 && !machine.int_widths().iter().any(|w| u32::from(*w) == bits)
                })
            {
                return true;
            }
        }
        for &ii in bd.inst_order.iter() {
            if func.dfg.inst_data(ii).opcode == forge_ir::Opcode::AtomicRmw {
                return true;
            }
            // 通用标量展开也覆盖无参数、原生位宽函数，不能只凭类型宽度决定是否改写。
            if wide_split::is_checked(func.dfg.inst_data(ii).opcode)
                || wide_split::saturating::handles(func.dfg.inst_data(ii).opcode)
                || integer_div::handles(func.dfg.inst_data(ii).opcode)
                || float_convert::handles(func.dfg.inst_data(ii).opcode)
                || func.dfg.inst_data(ii).opcode == forge_ir::Opcode::Fma
                || float_minmax::handles(func.dfg.inst_data(ii).opcode)
                || float_remainder::handles(func.dfg.inst_data(ii).opcode)
                || float_rounding::handles(func.dfg.inst_data(ii).opcode)
                || scalar_select::handles(func.dfg.inst_data(ii).opcode)
                || func.dfg.inst_data(ii).opcode == forge_ir::Opcode::ShuffleVector
                || wide_split::bit_ops::handles(func.dfg.inst_data(ii).opcode)
                || wide_split::shift::handles(func.dfg.inst_data(ii).opcode)
            {
                return true;
            }
            let inst = func.dfg.inst_data(ii);
            if inst.opcode == forge_ir::Opcode::InlineAsm {
                return true;
            }
            if matches!(
                inst.opcode,
                forge_ir::Opcode::Inttoptr | forge_ir::Opcode::Ptrtoint
            ) {
                // 即使两侧都是原生标量，也要显式处理截断/零扩展；机器直拷只适用于等宽。
                return true;
            }
            if matches!(
                inst.opcode,
                forge_ir::Opcode::Call | forge_ir::Opcode::CallIndirect
            ) {
                // 栈位置只有整签名规划后才知道。即使全是原生标量，也要进入
                // 计划/物化阶段，按目标类型宽度生成传出 Store。
                return true;
            }
            for r in inst.results.iter().chain(inst.operands.iter()) {
                let Some(t) = func.dfg.value_type(*r) else {
                    continue;
                };
                // 非原生窄整数也必须进入 IntWidth，尤其访存不能留给 isel 隐式扩宽。
                // bool 访存按单字节展开，比较按条件码扩展；向量由向量规则处理。
                if store.is_int(t)
                    && store.scalar_bits(t).is_some_and(|bits| {
                        (bits > 1
                            || matches!(
                                inst.opcode,
                                forge_ir::Opcode::Load
                                    | forge_ir::Opcode::Store
                                    | forge_ir::Opcode::Icmp
                            ))
                            && !machine.int_widths().iter().any(|w| u32::from(*w) == bits)
                    })
                {
                    return true;
                }
            }
        }
    }
    false
}

/// 一个合法化 pass：**只看 `func` 与 `ctx`**，返回自己改动了什么。
pub(crate) trait LegalizePass<M: TargetMachine> {
    /// pass 名（诊断/守卫用）。
    fn name(&self) -> &'static str;
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError>;
}

/// 驱动：定序 + 定点 + 变化报告。
pub(crate) struct LegalizeDriver<M: TargetMachine> {
    passes: Vec<Box<dyn LegalizePass<M>>>,
}

impl<M: TargetMachine> LegalizeDriver<M> {
    /// **标量批**：把原子、数值转换和整数除法表达为通用整数语义。
    ///
    /// ABI 边界先物化，再处理内部整数语义及精确访存。
    pub fn scalar() -> Self {
        Self {
            // 本批可产生宽整数；后续宽值批再拆肢并补齐窄整数，访存不随计算升位。
            passes: vec![
                Box::new(asm_operands::AsmOperandsPass),
                Box::new(atomic::AtomicPass),
                Box::new(scalar_select::ScalarSelectPass),
                Box::new(float_minmax::FloatMinMaxPass),
                Box::new(float_rounding::FloatRoundingPass),
                Box::new(float_fma::FloatFmaPass),
                Box::new(float_remainder::FloatRemainderPass),
                Box::new(float_convert::FloatConvertPass),
                // 所有整数除法先建循环 CFG，宽值块参数随后由 WideSplit 拆肢。
                Box::new(integer_div::IntegerDivPass),
            ],
        }
    }

    /// **宽值批**：多寄存器表示（宽值 → n 个原生宽 SSA 值）+ 位宽补位。
    ///
    /// **必须排在聚合批（`with_aggregates_except_va`）之后**（v27 M6-84，`WA-52`）：
    /// 跨 ABI 边界的宽值要先由计划相/聚合批改写成"按引用指针 / sret 缓冲 / 向量槽"，
    /// `wide_split` 才只面对**函数内部**的宽值。它以前排在标量批里 ⇒ 128 位标量一跨界就
    /// fail-closed（`宽值指令形态 Call`）。
    ///
    /// 检查算术由 `wide_split` 同时产出数值与标志；它在 `integer_div` **之后**；
    /// `int_width` 在 `wide_split` **之后**（否则会试图用不存在的 `bitcast [i64;2] ↔ i128`）。
    pub fn wide() -> Self {
        Self {
            passes: vec![
                Box::new(wide_split::WideSplitPass),
                Box::new(int_width::IntWidthPass),
            ],
        }
    }

    /// **分批**：聚合族（**不含 Va**）——供"先跑聚合、再排 ABI 槽、最后跑 Va"的入口用。
    ///
    /// 为什么必须能分批（v23 收尾 M7 实测的**帧槽重叠**）：`plan_abi_slots` 要把变参 ABI 槽
    /// （保存区 + `va_list` 对象）排在前端局部槽**之下**，它靠扫一遍 IR 算深度；而聚合族 pass
    /// **会新增 `Alloca`**（聚合槽）。若 ABI 槽在聚合族之前排定，lowering 看到的局部区就比排布时
    /// 假设的更大 ⇒ **新槽可能落进 ABI 槽区**（被游标推进/序言保存覆盖）⇒ 症状是"字段各自读对、
    /// 一起用就错、每次运行还不同"。分批后 ABI 槽看到的是**合法化之后**的 IR，两处深度一致。
    pub fn with_aggregates_except_va() -> Self {
        Self {
            passes: vec![
                // **计划相先行**（v24 M1）：只读地把 ABI 边界计划算出来，后面所有 pass 只消费它。
                Box::new(PlanPass),
                Box::new(AggParamPass),
                Box::new(AggStorePass),
                Box::new(AggCallPass),
                Box::new(AggLeftoverPass),
            ],
        }
    }

    /// 地址规范化必须在宽值拆分前执行：GEP 的索引可以比目标指针宽，
    /// 先按目标布局生成截断／符号扩展，再让整数合法化处理实际地址算术。
    pub fn addresses() -> Self {
        Self {
            passes: vec![Box::new(GepPass)],
        }
    }

    /// 物化须等 Va 登记完位置；这里只生成目标指针运算，不再引入 GEP 或宽整数。
    pub fn finalize() -> Self {
        Self {
            passes: vec![Box::new(MaterializePass)],
        }
    }

    /// **分批**：初始化 `VaStart`（要在 ABI 槽排定之后跑）。
    /// `schedule` 已先展开全部 `VaArg`，避免宽标量绕过整数合法化。
    pub fn va_only() -> Self {
        Self {
            passes: vec![Box::new(VaPass)],
        }
    }

    /// 聚合展开族（Stage 0.5）的**唯一**顺序定义。
    ///
    /// **入口现在按分批形态跑**（聚合族 → 排 ABI 槽 → va，见
    /// [`Self::with_aggregates_except_va`] / [`Self::va_only`]，原因是 ABI 槽必须看到聚合族
    /// 新建的 `Alloca`）；这一份"合并次序"是**契约与守卫**用的（`driver_has_the_documented_pass_order`
    /// 断言分批两份拼起来与它一致）。
    #[cfg_attr(not(test), allow(dead_code))]
    /// 次序不是随便的，两条方向相反的约束把它钉死：
    ///
    /// ① 变参先展开（它往常量池插初值常量、物化 `va_list` 对象，后面几个 pass 以及
    ///    `CompileState::new` 的常量池克隆都必须在它之后）；
    /// ② **形参先于实参/存储**：聚合形参的槽由 `agg-param` 建立并登记，"把聚合形参转发给
    ///    另一次调用""把聚合形参存进内存"都要读那个槽。此前次序是 `store → call → param`，
    ///    于是 by-ref 聚合形参转发时实参拆段看不到地址，直接 fail-closed
    ///    （`聚合实参拆段：值来源不支持（def Param(…))`）；
    /// ③ **大聚合 load 值传播（`agg-leftover`）排在实参之后**：它的使用处分派要靠"前面 pass
    ///    已经收拾干净"来判断没剩下东西，早了会对着未物化的聚合实参报错 ⇒ 因此把原来的
    ///    `agg-param` 拆成"形参（早）"与"load 传播（晚）"两个 pass（本批实测撞到才拆的）；
    /// ④ 聚合 store 展开先于 call（它引入打包常量，且必须在常量池克隆之前）；
    /// ⑤ call 结果拆段**先于**实参拆段（否则 `%q = call {i64,i64}` 传给后续 call 时，
    ///    实参已是段值、加载追踪会误判）——这一条在 `agg-call` **pass 内部**，与 pass 间次序无关。
    pub fn with_aggregates() -> Self {
        Self {
            passes: vec![
                // 计划相（只读）：算出 ABI 边界计划。
                Box::new(PlanPass),
                // 变参先展开：它往常量池插初值常量、物化 `va_list` 对象，后面几个 pass
                //（以及 `CompileState::new` 的常量池克隆）都必须在它之后。
                Box::new(VaPass),
                // 形参先于存储/实参：它们的地址来自这里（见上方 ②）。
                Box::new(AggParamPass),
                Box::new(AggStorePass),
                Box::new(AggCallPass),
                // load 值传播（见上方 ③）。
                Box::new(AggLeftoverPass),
                // 最后一步改写：物化相（v24 M1）+ GEP。
                Box::new(MaterializePass),
                Box::new(GepPass),
            ],
        }
    }

    /// pass 名（按执行序）——守卫与诊断读它，免得再抄一份清单。
    pub fn pass_names(&self) -> Vec<&'static str> {
        self.passes.iter().map(|p| p.name()).collect()
    }

    /// 按序跑一遍，返回**累计**改动量。
    pub fn run(
        &self,
        func: &mut Function,
        ctx: &mut LegalizeCtx<'_, M>,
    ) -> Result<ChangeSet, IrError> {
        if ctx.diagnostics.enabled(crate::Trace::Aggregate) {
            eprintln!(
                "[forge] 合法化驱动：{} 个 pass，次序 {:?}",
                self.passes.len(),
                self.pass_names()
            );
        }
        // `insertvalue` 在任何 pass 之前先降成 alloca/store/load；后续 ABI/物化
        // 不再看到链中聚合值（否则会被当地址用）。
        insertvalue::expand_insertvalues(func)?;
        extractvalue::expand_extractvalues(func)?;
        let mut total = ChangeSet::default();
        for pass in &self.passes {
            let c = pass.run(func, ctx)?;
            total.new_insts += c.new_insts;
            total.new_values += c.new_values;
            total.new_consts += c.new_consts;
            total.sret |= c.sret;
            if ctx.diagnostics.enabled(crate::Trace::Aggregate) {
                eprintln!(
                    "[forge] 合法化 pass {}：+{} 指令 / +{} 值 / +{} 常量 / sret={}",
                    pass.name(),
                    c.new_insts,
                    c.new_values,
                    c.new_consts,
                    c.sret
                );
            }
        }
        Ok(total)
    }
}

/// 量一次 IR 规模 → 跑 `f` → 报差值（每个 pass 的 `ChangeSet` 都这样来，口径单一）。
fn sized<F>(func: &mut Function, sret_before: Option<Value>, f: F) -> Result<ChangeSet, IrError>
where
    F: FnOnce(&mut Function) -> Result<(), IrError>,
{
    let before = IrSize::of(func);
    f(func)?;
    let sret = sret_before.is_none();
    Ok(IrSize::of(func).delta_to(before, sret))
}

/// **变参展开**（`VaStart`/`VaArg` → 显式 IR）：按 plan 的形状数据跑同一套算法。
///
/// v23 M6：它原来单独站在编译入口里（与聚合展开并列、各自 `if` 一次），现在也是驱动里的
/// 一个 pass——次序、报告口径与其余 pass 一致。输入 `(va, slots)` 由入口排好放进 ctx。
struct VaPass;
impl<M: TargetMachine> LegalizePass<M> for VaPass {
    fn name(&self) -> &'static str {
        "va"
    }
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let Some((va, slots)) = ctx.va.take() else {
            return Ok(ChangeSet::default());
        };
        let before = IrSize::of(func);
        let (n_objs, n_args) =
            crate::pipeline::va_expand::expand_va(func, &va, &slots, &mut ctx.agg_slots)?;
        if ctx.diagnostics.enabled(crate::Trace::Lower)
            || ctx.diagnostics.enabled(crate::Trace::Aggregate)
        {
            eprintln!(
                "[forge] 变参初始化：物化 {n_objs} 份对象、剩余取值 {n_args} 条\
                 （形状 {}、保存区深度 {}、对象深度 {}）",
                va.shape.as_deref().unwrap_or("<explicit>"),
                slots.save_depth,
                slots.obj_depth
            );
        }
        Ok(IrSize::of(func).delta_to(before, false))
    }
}

/// **计划相**（v24 M1）：只读地算出 ABI 边界计划（`ctx.edges`），**不改 IR**。
///
/// 为什么单独一个 pass：v23 的合法化把"决策"和"就地改写"缠在同一遍里，于是 pass 次序
/// 变成了语义（四个缺陷的共同形状）。计划相只读 ⇒ 它排第几都不影响结果；
/// 物化相（后续批次）拿到计划后单遍改写。
///
/// 判据（`plan.rs` 的单测）：IR 规模在计划相前后**逐项相等**；位置表写一次。
struct PlanPass;
impl<M: TargetMachine> LegalizePass<M> for PlanPass {
    fn name(&self) -> &'static str {
        "plan"
    }
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let before = IrSize::of(func);
        let edges = plan::plan_abi_edges_cached(
            func,
            ctx.machine,
            ctx.registry,
            &ctx.conv,
            ctx.module_sigs.as_deref(),
            ctx.plan_cache.as_deref(),
        )?;
        // **机读出口**（v25 M3）：计划规模与"问了几次引擎"落成事件（CI 可统计）。
        crate::pipeline::events::emit(
            "LEGALIZE-PLAN",
            ctx.diagnostics.options(),
            &[
                (
                    "fn",
                    crate::pipeline::events::Field::Str(func.name.as_ref()),
                ),
                (
                    "actionable",
                    crate::pipeline::events::Field::Usize(edges.actionable()),
                ),
                ("plans", crate::pipeline::events::Field::Usize(edges.plans)),
            ],
        );
        if ctx.diagnostics.enabled(crate::Trace::Aggregate) {
            eprintln!(
                "[forge] ABI 计划 {}：{} 条可动边界（{}）",
                func.name,
                edges.actionable(),
                edges.summary()
            );
        }
        ctx.edges = Some(edges);
        // 计划相**声明零改动**：`delta_to` 会算出 0（只读是契约，不是巧合）。
        Ok(IrSize::of(func).delta_to(before, false))
    }
}

/// **物化相**（v24 M1 Phase B）：按指令序单遍把 `Places` 里的内存档值展开成显式 IR。
///
/// 排在所有"会登记位置"的 pass **之后**（形参/存储/调用/load 传播），`gep` 之前。
/// 它自己构造块内指令序并**一次写回** ⇒ 生成指令天生排在消费者之前（不需要事后搬运）。
struct MaterializePass;
impl<M: TargetMachine> LegalizePass<M> for MaterializePass {
    fn name(&self) -> &'static str {
        "materialize"
    }
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let cs = materialize::materialize_memory_uses(func, &mut ctx.agg_slots)?;
        Ok(cs)
    }
}

/// 聚合字面量 store → 按目标布局写入精确对象字节，不扩大尾部访问范围。
struct AggStorePass;
impl<M: TargetMachine> LegalizePass<M> for AggStorePass {
    fn name(&self) -> &'static str {
        "agg-store"
    }
    fn run(
        &self,
        func: &mut Function,
        _ctx: &mut LegalizeCtx<'_, M>,
    ) -> Result<ChangeSet, IrError> {
        sized(func, Some(Value::new(0)), |f| {
            agg_store::expand_agg_stores(f)
        })
    }
}

/// 调用相关：sret 形参、call 结果拆段、by-ref 实参、宽聚合返回。
struct AggCallPass;
impl<M: TargetMachine> LegalizePass<M> for AggCallPass {
    fn name(&self) -> &'static str {
        "agg-call"
    }
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let before = IrSize::of(func);
        let had_sret = ctx.sret_ptr.is_some();
        // **计划相必须先跑**（驱动恒把 `PlanPass` 排首位，由
        // `driver_has_the_documented_pass_order` 钉住）⇒ 缺计划是内部错误。
        let edges = ctx
            .edges
            .as_ref()
            .ok_or_else(|| IrError::Internal("合法化计划缺失（PlanPass 未跑）".to_string()))?;
        let sret = agg_call::expand_sret_return(func, edges)?;
        if sret.is_some() {
            ctx.sret_ptr = sret;
        }
        agg_call::expand_large_agg_call_results(func, edges, &mut ctx.agg_slots)?;
        agg_call::expand_integer_extensions(func, edges)?;
        agg_call::expand_agg_call_args(func, edges, &mut ctx.agg_slots)?;
        agg_call::metadata::expand(func, edges)?;
        agg_call::expand_large_agg_ret(func, edges, &mut ctx.agg_slots, ctx.sret_ptr)?;
        Ok(IrSize::of(func).delta_to(before, !had_sret && ctx.sret_ptr.is_some()))
    }
}

/// 形参侧：宽聚合形参接收（**只管形参**——槽先立起来，后面 store/call 才有地址可用）。
struct AggParamPass;
impl<M: TargetMachine> LegalizePass<M> for AggParamPass {
    fn name(&self) -> &'static str {
        "agg-param"
    }
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let before = IrSize::of(func);
        let edges = ctx
            .edges
            .as_ref()
            .ok_or_else(|| IrError::Internal("合法化计划缺失（PlanPass 未跑）".to_string()))?;
        ctx.aggregate_flow =
            aggregate_flow::Flow::prepare(func, ctx.machine.int_widths(), &mut ctx.agg_slots)?;
        ctx.entry_sret_value = agg_param::expand_large_agg_params(func, edges, &mut ctx.agg_slots)?;
        Ok(IrSize::of(func).delta_to(before, false))
    }
}

/// 物化剩余对象使用，再删除已无人引用的聚合快照描述 load。
///
/// 必须排在 `agg-call` 之后，确保调用和返回先消费其对象表示；这里若仍有
/// 聚合使用就明确拒绝。对象大小不参与分派，也不能在使用点重读外部源地址。
struct AggLeftoverPass;
impl<M: TargetMachine> LegalizePass<M> for AggLeftoverPass {
    fn name(&self) -> &'static str {
        "agg-leftover"
    }
    fn run(&self, func: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let before = IrSize::of(func);
        std::mem::take(&mut ctx.aggregate_flow).finish(func, &mut ctx.agg_slots)?;
        agg_param::expand_large_aggs(func, &mut ctx.agg_slots)?;
        Ok(IrSize::of(func).delta_to(before, false))
    }
}

/// GEP 常量折叠/形状展开。
struct GepPass;
impl<M: TargetMachine> LegalizePass<M> for GepPass {
    fn name(&self) -> &'static str {
        "gep"
    }
    fn run(
        &self,
        func: &mut Function,
        _ctx: &mut LegalizeCtx<'_, M>,
    ) -> Result<ChangeSet, IrError> {
        sized(func, Some(Value::new(0)), gep::expand_geps)
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod wide_boundary_tests;
