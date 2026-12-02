//! 通用 ABI 引擎：**规则（约定） + 绑定（ISA 寄存器） + 目标能力** → [`AbiPlan`]。
//!
//! 调用方与被调方共用同一个引擎与同一份 plan：不再有两处手写序列靠约定"对齐"
//! （这正是旧设计里 sret 位置、栈参数偏移、callee-saved 序列各自为政的根源）。

use std::collections::BTreeMap;

use crate::binding::AbiBinding;
use crate::error::AbiError;
use crate::plan::{
    AbiPlan, ArgLoc, CalleeSavedPlan, DeclAttrs, Extension, HiddenSlots, Placement, PointerLoc,
    Purpose, RegRef, RetLoc, StackLayout, VaAggregateArgRule, VaArea, VaArgRule, VaArgRules,
    VaField, VaSaveArea, VaSaveSlot, VaStart,
};
use crate::registry::AbiHooks;
use crate::rules::{AbiRules, ClassAction, IndirectVia, PositionRule, SlotsSpec};
use crate::ty::{TyKind, TyView};

/// 目标布局与寄存器资源视图，不承担指令选择。规划只描述边界义务；
/// 搬运、保存和恢复是否可编码，由后端按真实操作数与请求扩展分别验证。
pub trait AbiTarget {
    /// 与分配器相同的物理资源契约。编码号、值类和 ABI 目录下标都不推导别名。
    fn register_topology(&self) -> forge_ir::RegTopology;
    /// 默认地址空间中 ABI 指针的真实布局；独立于整数寄存器容量和栈槽单位。
    fn pointer_layout(&self) -> TyView;
    /// ISA 名。
    fn isa_name(&self) -> &str;
    /// 可供 ABI 绑定选择的具名视图总数；多个视图可指向相同物理存储。
    fn reg_count(&self) -> u32;
    /// 寄存器名（诊断/快照用）。
    fn reg_name(&self, index: u32) -> Option<String>;
    /// **寄存器类**（v23 M2）：产物里存有类型的 `RegClass`（不是无人读的类名串）——
    /// 消费端（生成物/发射）拿到就能直接构造物理寄存器、判 FP/VEC 族。
    fn reg_class(&self, index: u32) -> forge_ir::RegClass;
    /// **类内号**（v23 M2）：发射侧要的那个（`Reg::from_index(slot, class)`）。
    ///
    /// 编码号与 ABI 目录下标独立，不能按类别或文件大小推算。
    /// 引擎把目标声明的编号记进 `RegRef.slot`，下游因此不必回查。
    fn reg_slot(&self, index: u32) -> u32;
    /// 按名字查号。
    fn reg_index(&self, name: &str) -> Option<u32>;
    /// 是否固定用途而禁止 ABI 参数使用（零寄存器、平台寄存器、sp/fp 等）。
    /// 分配器 scratch 和分配数量上限不属于固定用途，不能据此跳过约定位置。
    fn pinned(&self, index: u32) -> bool;
    /// 可分配的通用寄存器（用于推导"被调方可能破坏谁"）。
    fn allocatable(&self) -> Vec<u32>;
    /// 所有可分配视图，包含主 ABI 视图之外的宽视图。
    /// ABI 池编号只标识传参位置，不能用它代替机器可写的完整位范围。
    fn allocatable_views(&self) -> Vec<forge_ir::PReg> {
        self.allocatable()
            .into_iter()
            .filter(|&i| !self.pinned(i))
            .map(|i| forge_ir::PReg::new(self.reg_slot(i), self.reg_class(i)))
            .collect()
    }
    /// spill 搬运可借用的 scratch。
    fn spill_scratch(&self) -> Vec<u32> {
        Vec::new()
    }
    /// 链接寄存器（ra/lr）。
    fn link_reg(&self) -> Option<u32> {
        None
    }
}

/// 一个函数的 ABI 视图（调用方/被调方共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// `(名字, 类型)`；名字只用于诊断与快照。
    pub params: Vec<(String, TyView)>,
    /// 每条形参的**声明属性**（LLVM `byval`/`sret`/`inreg`/`zeroext`/`signext`/`align`）。
    ///
    /// 可以比 `params` 短（缺的按默认处理，见 [`Signature::attr`]）——前端只有"部分参数
    /// 带属性"时不必补齐一长串默认值。
    pub attrs: Vec<DeclAttrs>,
    /// **返回位**：`rets[0]` 就是单值返回的那个类型（[`Signature::ret`]）；
    /// `rets.len() > 1` = **多值返回**（IR 的 `returns: Vec<TypeId>`，例如 ScalarPair
    /// 拆出来的两个标量、或 `(i64, i64, i64)` 三个独立标量）。
    ///
    /// 为什么不是单个 `Option<TyView>`：多值返回的每个值**各自**分类、各自占一个返回寄存器
    /// （v20 A6：`RetLoc::RegPair`/`RegGroup`），把多个值折叠成一个"聚合类型"会让引擎
    /// 按 HFA/聚合规则重排（`(f32,f32,f32,f32)` 的四个独立返回与一个 16 字节 HFA **不是**
    /// 同一件事）。
    pub rets: Vec<TyView>,
    /// 首个返回值的声明属性；额外结果使用默认属性。
    /// `byval`/`sret` 在返回位没有意义，引擎忽略它们。
    pub ret_attrs: DeclAttrs,
    pub variadic: bool,
    /// **命名参数个数**（变参函数里 `i >= fixed_count` 的是"未命名实参"；
    /// 未命名实参使用约定声明的分类及寄存器/栈规则）。
    pub fixed_count: usize,
}

impl Signature {
    /// 单值返回的签名（`ret = None` ⇒ 无返回）。
    pub fn new(params: Vec<(String, TyView)>, ret: Option<TyView>) -> Self {
        let n = params.len();
        Self {
            params,
            attrs: Vec::new(),
            rets: ret.into_iter().collect(),
            ret_attrs: DeclAttrs::default(),
            variadic: false,
            fixed_count: n,
        }
    }

    /// **多值返回**的签名（每个值各自占一个返回寄存器；空 = 无返回）。
    pub fn with_rets(params: Vec<(String, TyView)>, rets: Vec<TyView>) -> Self {
        let n = params.len();
        Self {
            params,
            attrs: Vec::new(),
            rets,
            ret_attrs: DeclAttrs::default(),
            variadic: false,
            fixed_count: n,
        }
    }

    /// 主返回类型（`rets.first()`）。
    pub fn ret(&self) -> Option<&TyView> {
        self.rets.first()
    }

    /// 带**声明属性**的签名（可与 `params` 等长，也可更短）。
    pub fn with_attrs(mut self, attrs: Vec<DeclAttrs>) -> Self {
        self.attrs = attrs;
        self
    }

    /// 返回值属性。
    pub fn with_ret_attrs(mut self, attrs: DeclAttrs) -> Self {
        self.ret_attrs = attrs;
        self
    }

    /// 第 `i` 个形参的声明属性（缺省 = 无属性）。
    pub fn attr(&self, i: usize) -> DeclAttrs {
        self.attrs.get(i).copied().unwrap_or_default()
    }

    /// 变参：`fixed` 是命名参数个数，其余为未命名实参。
    pub fn variadic(mut self, fixed: usize) -> Self {
        self.variadic = true;
        self.fixed_count = fixed;
        self
    }
}

/// 池的游标状态（按 `position` 规则推进）。
#[derive(Clone)]
struct Pools<'a> {
    position: PositionRule,
    binding: &'a AbiBinding,
    target: &'a dyn AbiTarget,
    rules: &'a AbiRules,
    cache: BTreeMap<String, Vec<RegRef>>,
    /// 按类计数时的游标（池名 → 下一个可用下标）。
    cursors: BTreeMap<String, usize>,
    /// 按位置计数时**共享**的位置游标（int/float/vector 共用）。
    shared_cursor: usize,
}

impl<'a> Pools<'a> {
    fn get(&mut self, pool: &str) -> Result<&Vec<RegRef>, AbiError> {
        if !self.cache.contains_key(pool) {
            let regs = self.binding.resolve_pool(pool, self.target)?;
            self.cache.insert(pool.to_string(), regs);
        }
        Ok(&self.cache[pool])
    }

    /// 当前游标（按位置规则时 int/float/vector 共用）。
    fn cursor(&self, pool: &str) -> usize {
        match self.position {
            PositionRule::ByClass => *self.cursors.get(pool).unwrap_or(&0),
            PositionRule::ByPosition => self.shared_cursor,
        }
    }

    fn set_cursor(&mut self, pool: &str, at: usize) {
        match self.position {
            PositionRule::ByClass => {
                self.cursors.insert(pool.to_string(), at);
            }
            PositionRule::ByPosition => {
                self.shared_cursor = at;
            }
        }
    }

    /// 连续取 `n` 个可用槽；**不够就一个都不取**（不推进游标）。
    ///
    /// 固定用途（pinned）与被 hidden 占用的寄存器会被**占位跳过**——位置计数里
    /// 它们同样消耗一个位置，这一点是 Windows x64/AAPCS64 都对得上的。
    fn take_n(
        &mut self,
        pool: &str,
        n: usize,
        skip_used: &[u32],
    ) -> Result<Option<Vec<RegRef>>, AbiError> {
        self.take_aligned(pool, n, skip_used, 1)
    }

    /// 从对齐的池位置开始取完整连续组。跳过固定/隐藏槽后重新检查起点，
    /// 否则偶数位置被占用时会错误地从奇数位置开始。失败不提交任何游标变更。
    fn take_aligned(
        &mut self,
        pool: &str,
        n: usize,
        skip_used: &[u32],
        alignment: usize,
    ) -> Result<Option<Vec<RegRef>>, AbiError> {
        let regs = self.get(pool)?.clone();
        let mut k = self
            .cursor(pool)
            .checked_next_multiple_of(alignment)
            .ok_or_else(|| crate::stack::error(&self.rules.name, "寄存器起始槽对齐溢出"))?;
        if n > regs.len().saturating_sub(k) {
            return Ok(None);
        }
        let mut picked: Vec<RegRef> = Vec::with_capacity(n);
        while picked.len() < n {
            let Some(r) = regs.get(k) else {
                return Ok(None); // 池不够：整组落到栈
            };
            k += 1;
            if self.target.pinned(r.index) || used_view(self.target, skip_used, r) {
                picked.clear();
                k = k
                    .checked_next_multiple_of(alignment)
                    .ok_or_else(|| crate::stack::error(&self.rules.name, "寄存器起始槽对齐溢出"))?;
                continue;
            }
            picked.push(r.clone());
        }
        self.set_cursor(pool, k);
        Ok(Some(picked))
    }

    /// 取一个槽。
    fn take(&mut self, pool: &str, skip_used: &[u32]) -> Result<Option<RegRef>, AbiError> {
        Ok(self.take_n(pool, 1, skip_used)?.map(|mut v| v.remove(0)))
    }

    /// 参数整组分配失败后的行为显式来自规则，不从约定名或寄存器宽度推断。
    /// 只耗尽所选池；按位置约定则推进共享位置，不能回退已经更靠后的游标。
    fn take_argument(
        &mut self,
        pool: &str,
        n: usize,
        skip_used: &[u32],
        exhaustion: crate::rules::PoolExhaustion,
        alignment: usize,
    ) -> Result<Option<Vec<RegRef>>, AbiError> {
        let result = self.take_aligned(pool, n, skip_used, alignment)?;
        if result.is_none() && exhaustion == crate::rules::PoolExhaustion::Exhaust {
            let end = self.get(pool)?.len().max(self.cursor(pool));
            self.set_cursor(pool, end);
        }
        Ok(result)
    }

    /// 对象分槽只认绑定的寄存器容量。拒绝空池与混宽池，
    /// 避免取第一个寄存器的宽度后，在其余槽上发生截断或错误分类。
    fn slot_count(&mut self, pool: &str, slots: &SlotsSpec, ty: &TyView) -> Result<u32, AbiError> {
        let bytes = if matches!(slots, SlotsSpec::Named(name) if name == "register") {
            Some(self.register_capacity(pool)?)
        } else {
            None
        };
        slots
            .resolve(ty, bytes)
            .ok_or_else(|| AbiError::Unsupported {
                conv: self.rules.name.clone(),
                what: format!(
                    "类型 `{}` 在池 `{pool}` 不适用槽数规则 `{slots:?}`",
                    crate::plan::ty_text(ty)
                ),
            })
    }

    /// 分槽与自然对齐使用同一寄存器容量来源，绝不使用指针或栈槽宽度替代。
    fn register_capacity(&mut self, pool: &str) -> Result<u32, AbiError> {
        let mut bits = None;
        let rules = self.rules;
        let bad = || AbiError::Unsupported {
            conv: rules.name.clone(),
            what: format!(
                "slots=register / start_align 要求池 `{pool}` 包含等宽、至少八位的寄存器"
            ),
        };
        for reg in self.get(pool)?.clone() {
            // 等宽检查保留精确位数，不能把 16／17 位视图都取整成两字节而当作等宽。
            let width = u32::from(reg.class.bits());
            if width < 8 || bits.is_some_and(|b| b != width) {
                return Err(bad());
            }
            bits = Some(width);
        }
        // 对象容量只含完整字节；精确位数与物理拓扑一致，不维护另一份宽度表。
        bits.map(|bits| bits / 8).ok_or_else(bad)
    }

    fn start_alignment(
        &mut self,
        pool: &str,
        rule: crate::rules::SlotAlignment,
        ty: &TyView,
    ) -> Result<usize, AbiError> {
        match rule {
            crate::rules::SlotAlignment::None => Ok(1),
            crate::rules::SlotAlignment::Slots(slots) => {
                if !slots.is_power_of_two() {
                    return Err(crate::stack::error(
                        &self.rules.name,
                        "start_align.slots 必须是非零的 2 的幂",
                    ));
                }
                Ok(slots as usize)
            }
            crate::rules::SlotAlignment::Natural { max_slots } => {
                // hook 产生的动作不经过规则表校验，执行时也必须拒绝零/非幂上限。
                if !max_slots.is_power_of_two() {
                    return Err(crate::stack::error(
                        &self.rules.name,
                        "start_align.max_slots 必须是非零的 2 的幂",
                    ));
                }
                if ty.natural_align == 0 || !ty.natural_align.is_power_of_two() {
                    return Err(crate::stack::error(
                        &self.rules.name,
                        "类型自然对齐必须是非零的 2 的幂",
                    ));
                }
                let bytes = self.register_capacity(pool)?;
                if !bytes.is_power_of_two() {
                    return Err(crate::stack::error(
                        &self.rules.name,
                        "自然槽对齐要求寄存器容量为 2 的幂",
                    ));
                }
                Ok(ty.natural_align.div_ceil(bytes).min(max_slots) as usize)
            }
        }
    }

    /// 两池取槽也必须是一次事务：任一池耗尽时，恢复两种位置计数方式的游标。
    /// 否则整个对象落栈后，后续实参仍会失去本来可用的寄存器。
    fn take_pair(
        &mut self,
        lo: &str,
        hi: &str,
        skip_used: &[u32],
    ) -> Result<Option<(RegRef, RegRef)>, AbiError> {
        let cursors = self.cursors.clone();
        let shared_cursor = self.shared_cursor;
        let l = self.take(lo, skip_used)?;
        let h = self.take(hi, skip_used)?;
        if let (Some(l), Some(h)) = (l, h) {
            return Ok(Some((l, h)));
        }
        self.cursors = cursors;
        self.shared_cursor = shared_cursor;
        Ok(None)
    }

    /// 按对象片段跨池取槽；任一类耗尽时回滚整个对象，包括已取到的另一类。
    fn take_parts(
        &mut self,
        parts: &[crate::RegisterPart],
        int_pool: &str,
        float_pool: &str,
        skip_used: &[u32],
    ) -> Result<Option<Vec<RegRef>>, AbiError> {
        let cursors = self.cursors.clone();
        let shared_cursor = self.shared_cursor;
        let mut regs = Vec::with_capacity(parts.len());
        for part in parts {
            let pool = match part.carrier {
                crate::Carrier::Integer { .. } => int_pool,
                _ => float_pool,
            };
            match self.take(pool, skip_used) {
                Ok(Some(reg)) => regs.push(reg),
                result => {
                    self.cursors = cursors;
                    self.shared_cursor = shared_cursor;
                    return result.map(|_| None);
                }
            }
        }
        crate::carriers::validate_parts(
            self.target,
            &self.rules.name,
            parts,
            parts,
            &regs.iter().collect::<Vec<_>>(),
        )?;
        Ok(Some(regs))
    }

    /// 分类的资源条件使用与正式分配相同的取槽算法，但在私有游标上探查。
    /// 因此 pinned、隐藏参数、起点对齐和共享位置均参与判断，失败不会吞掉剩余槽。
    fn can_allocate(
        &self,
        classification: &Classification,
        ty: &TyView,
        skip_used: &[u32],
    ) -> Result<bool, AbiError> {
        let mut probe = self.clone();
        let regs = match &classification.action {
            ClassAction::Direct {
                pool,
                slots,
                start_align,
                ..
            } => {
                let count = probe.slot_count(pool, slots, ty)?;
                let alignment = probe.start_alignment(pool, *start_align, ty)?;
                probe.take_aligned(pool, count as usize, skip_used, alignment)?
            }
            ClassAction::Pair { lo, hi, .. } => probe
                .take_pair(lo, hi, skip_used)?
                .map(|(lo, hi)| vec![lo, hi]),
            ClassAction::Eightbyte {
                int_pool,
                float_pool,
            } => probe.take_parts(
                classification.parts.as_deref().expect("eightbyte 已分类"),
                int_pool,
                float_pool,
                skip_used,
            )?,
            // eightbyte 的类型分类可直接得到 MEMORY／Ignore，不再探查寄存器。
            ClassAction::Stack { .. } => return Ok(false),
            ClassAction::Ignore => return Ok(true),
            ClassAction::Indirect { .. } => {
                return Err(AbiError::Unsupported {
                    conv: self.rules.name.clone(),
                    what: "requires_registers 不能用于间接动作".into(),
                });
            }
        };
        let Some(regs) = regs else {
            return Ok(false);
        };
        // 可用位置不等于能承载对象。无效映射或绑定容量不足应报告错误，不能
        // 当成池耗尽而悄悄改用另一套表示。
        crate::carriers::action_parts(
            self.target,
            &self.rules.name,
            ty,
            &regs.iter().collect::<Vec<_>>(),
            classification.parts.as_deref(),
        )?;
        Ok(true)
    }

    /// 预占一个池的槽位（hidden 指针占位：把游标推到 slot 之后）。
    fn reserve_slot(&mut self, pool: &str, slot: u32) {
        let at = self.cursor(pool).max(slot as usize + 1);
        self.set_cursor(pool, at);
    }

    fn va_start(&self, stack_bytes: u32) -> Result<VaStart, AbiError> {
        let slots = |pool: &str| {
            u32::try_from(self.cursor(pool))
                .map_err(|_| crate::stack::error(&self.rules.name, "变参起始槽号超出计划范围"))
        };
        Ok(VaStart {
            int_slots: slots(&self.rules.int_pool)?,
            float_slots: slots(&self.rules.float_pool)?,
            stack_bytes,
        })
    }
}

use crate::stack::StackAlloc;

/// 引擎入口：算出一个签名的完整调用计划。
///
/// **两侧对称**：同一份 plan 既描述调用方怎么写（[`StackLayout::caller_offset`]、
/// 实参落点），也描述被调方怎么收（栈参数偏移、hidden 槽、callee-saved 集合）。
pub fn plan_fn(
    target: &dyn AbiTarget,
    rules: &AbiRules,
    binding: &AbiBinding,
    sig: &Signature,
    hooks: Option<&dyn AbiHooks>,
) -> Result<AbiPlan, AbiError> {
    rules.validate()?;
    binding.validate()?;
    for ty in sig.params.iter().map(|(_, ty)| ty).chain(sig.rets.iter()) {
        crate::carriers::validate_formats(&rules.name, ty)?;
    }
    if sig.variadic && sig.fixed_count > sig.params.len() {
        return Err(crate::stack::error(
            &rules.name,
            "命名参数个数超过签名参数总数",
        ));
    }
    let stack_limit = crate::stack::limit(&rules.name, &target.pointer_layout())?;
    if sig
        .attrs
        .iter()
        .chain([&sig.ret_attrs])
        .any(|a| a.align == Some(0))
    {
        return Err(crate::stack::error(&rules.name, "声明对齐必须非零"));
    }
    if sig.ret_attrs.inreg && sig.rets.is_empty() {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: "无返回值无法消费 inreg 返回声明".into(),
        });
    }
    if binding.conv != rules.name {
        return Err(AbiError::BadRules {
            name: binding.isa.clone(),
            why: format!(
                "绑定声称约定 `{}`，但规则是 `{}`——两者必须一致",
                binding.conv, rules.name
            ),
        });
    }

    let mut pools = Pools {
        position: rules.position,
        binding,
        target,
        rules,
        cache: BTreeMap::new(),
        cursors: BTreeMap::new(),
        shared_cursor: 0,
    };
    // 返回寄存器与参数寄存器是**两套位置序列**（x86：返回在 RAX/XMM0，参数从 RCX/RDI 起；
    // 按位置计数的约定若共用游标，一个 2 槽返回会把第一个参数挤到第 3 个位置）。
    let mut ret_pools = Pools {
        position: rules.return_position.unwrap_or(rules.position),
        binding,
        target,
        rules,
        cache: BTreeMap::new(),
        cursors: BTreeMap::new(),
        shared_cursor: 0,
    };
    let mut hidden = HiddenSlots::default();
    let mut skip_used: Vec<u32> = Vec::new();
    let mut implicit_sret = false;

    // ① 返回值先分类：`Indirect{HiddenSret}` 要预占 hidden 槽（x86 RCX / AAPCS64 x8 /
    //    riscv a0），并且**用户实参要从它之后开始**（这正是旧实现"首 int 槽"的
    //    硬编码想表达、但换个 ISA 就错的那件事）。
    //
    // **多值返回**（v20 A6，`rets.len() > 1`）：每个值**各自分类、各自占一个返回寄存器**，
    // 于是 `(i64, i64, i64)` 拿到三个连续返回槽、ScalarPair 的第一个值不再需要"第二个返回
    // 寄存器 = 类内号 1"这种 ISA 特定的硬编码。约束（明确拒绝、不猜）：每个值必须分类成
    // `Direct { slots = 1 }`（多槽类型属于"单值聚合"路径），且**全部**能取到寄存器。
    let mut ret = RetLoc::Void;
    let mut ret_parts = vec![Vec::new(); sig.rets.len()];
    if sig.rets.len() > 1 {
        let mut regs: Vec<RegRef> = Vec::with_capacity(sig.rets.len());
        for (i, ty) in sig.rets.iter().enumerate() {
            let attrs = if i == 0 {
                sig.ret_attrs
            } else {
                DeclAttrs::default()
            };
            let action = classify(
                &mut ret_pools,
                ty,
                false,
                hooks,
                ClassDir::Ret,
                &attrs,
                &skip_used,
            )?;
            let (pool, slots, start_align) = match &action.action {
                ClassAction::Direct {
                    pool,
                    slots,
                    start_align,
                    ..
                } => (pool, slots, start_align),
                other => {
                    return Err(AbiError::Unsupported {
                        conv: rules.name.clone(),
                        what: format!(
                            "多值返回：第 {i} 个值 `{}` 的分类是 {other:?}——多值返回要求每个值都是\
                             单寄存器（`direct {{ slots = 1 }}`；聚合/HFA/按引用请用**单个**值表达）",
                            crate::plan::ty_text(ty)
                        ),
                    });
                }
            };
            let n = ret_pools.slot_count(pool, slots, ty)?;
            if n != 1 {
                return Err(AbiError::Unsupported {
                    conv: rules.name.clone(),
                    what: format!(
                        "多值返回：第 {i} 个值 `{}` 要 {n} 个槽——多值返回只支持单槽值",
                        crate::plan::ty_text(ty)
                    ),
                });
            }
            let alignment = ret_pools.start_alignment(pool, *start_align, ty)?;
            match ret_pools.take_aligned(pool, 1, &skip_used, alignment)? {
                Some(mut selected) => {
                    let r = selected.remove(0);
                    ret_parts[i] = crate::carriers::action_parts(
                        target,
                        &rules.name,
                        ty,
                        &[&r],
                        action.parts.as_deref(),
                    )?;
                    regs.push(r);
                }
                None => {
                    return Err(AbiError::PoolExhausted {
                        conv: rules.name.clone(),
                        arg: 0,
                        pool: pool.clone(),
                    });
                }
            }
        }
        ret = match regs.len() {
            0 => RetLoc::Void,
            1 => RetLoc::Reg {
                reg: regs.remove(0),
            },
            2 => RetLoc::RegPair {
                lo: regs[0].clone(),
                hi: regs[1].clone(),
            },
            _ => RetLoc::RegGroup { regs },
        };
    }
    let ret_view = if sig.rets.len() > 1 {
        None // 多值返回已在上面处理；下面这段是单值/隐式间接返回的老路径
    } else {
        sig.ret().cloned()
    };
    let ret_action = match &ret_view {
        Some(ty) => classify(
            &mut ret_pools,
            ty,
            false,
            hooks,
            ClassDir::Ret,
            &sig.ret_attrs,
            &skip_used,
        )?,
        None => Classification {
            action: ClassAction::Ignore,
            parts: None,
        },
    };
    {
        // 返回值使用独立返回池；隐藏地址在协议输入预留后按声明时机分配。
        let pools = &mut ret_pools;
        match (&ret_view, &ret_action.action) {
            (None, _) => {}
            (
                Some(ty),
                ClassAction::Direct {
                    pool,
                    slots,
                    start_align,
                    ..
                },
            ) => {
                let n = pools.slot_count(pool, slots, ty)?;
                let alignment = pools.start_alignment(pool, *start_align, ty)?;
                if n == 0 {
                    ret = RetLoc::Void;
                } else if n == 1 {
                    match pools.take_aligned(pool, 1, &skip_used, alignment)? {
                        Some(mut regs) => {
                            ret = RetLoc::Reg {
                                reg: regs.remove(0),
                            }
                        }
                        None => {
                            return Err(AbiError::PoolExhausted {
                                conv: rules.name.clone(),
                                arg: 0,
                                pool: pool.clone(),
                            });
                        }
                    }
                } else if n == 2 {
                    match pools.take_aligned(pool, 2, &skip_used, alignment)? {
                        Some(mut regs) if regs.len() == 2 => {
                            ret = RetLoc::RegPair {
                                lo: regs.remove(0),
                                hi: regs.remove(0),
                            }
                        }
                        _ => {
                            return Err(AbiError::Unsupported {
                                conv: rules.name.clone(),
                                what: format!(
                                    "返回值 `{}` 需要 2 个寄存器槽，池 `{pool}` 不够",
                                    crate::plan::ty_text(ty)
                                ),
                            });
                        }
                    }
                } else {
                    // 三/四成员 HFA 与窄整数目标均可需要更多槽；片段描述负责其对象映射。
                    ret = RetLoc::RegGroup {
                        regs: pools
                            .take_aligned(pool, n as usize, &skip_used, alignment)?
                            .ok_or_else(|| AbiError::PoolExhausted {
                                conv: rules.name.clone(),
                                arg: 0,
                                pool: pool.clone(),
                            })?,
                    };
                }
            }
            (Some(ty), ClassAction::Pair { lo, hi, .. }) => {
                match pools.take_pair(lo, hi, &skip_used)? {
                    Some((l, h)) => ret = RetLoc::RegPair { lo: l, hi: h },
                    _ => {
                        return Err(AbiError::Unsupported {
                            conv: rules.name.clone(),
                            what: format!(
                                "返回值 `{}` 的 (lo,hi) 拆分取不到寄存器（两个池里至少有一个不够）",
                                crate::plan::ty_text(ty)
                            ),
                        });
                    }
                }
            }
            (
                Some(_),
                ClassAction::Eightbyte {
                    int_pool,
                    float_pool,
                },
            ) => {
                let parts = ret_action.parts.as_deref().expect("eightbyte 已分类");
                let mut regs = pools
                    .take_parts(parts, int_pool, float_pool, &skip_used)?
                    .ok_or_else(|| AbiError::Unsupported {
                        conv: rules.name.clone(),
                        what: "eightbyte 返回寄存器不足".into(),
                    })?;
                ret = match regs.len() {
                    0 => RetLoc::Void,
                    1 => RetLoc::Reg {
                        reg: regs.remove(0),
                    },
                    2 => RetLoc::RegPair {
                        lo: regs.remove(0),
                        hi: regs.remove(0),
                    },
                    _ => RetLoc::RegGroup { regs },
                };
            }
            (Some(ty), ClassAction::Indirect { via }) => match via {
                IndirectVia::HiddenSret => {
                    implicit_sret = true;
                    ret = RetLoc::Indirect {
                        size: ty.size,
                        align: ty.align.max(sig.ret_attrs.align.unwrap_or(1)),
                    };
                }
                IndirectVia::CallerStackCopy => {
                    unreachable!("分类已拒绝返回位 caller_stack_copy");
                }
            },
            (Some(ty), ClassAction::Stack { align }) => {
                // 栈返回与显式间接返回使用同一隐藏地址契约，不另选一套未验证的槽。
                implicit_sret = true;
                ret = RetLoc::Indirect {
                    size: ty.size,
                    align: align
                        .unwrap_or(ty.align)
                        .max(sig.ret_attrs.align.unwrap_or(1)),
                };
            }
            (Some(_), ClassAction::Ignore) => {}
        }
    }

    // ② context（Swift self / Go context / 闭包 env）：占掉约定声明的槽。
    if let Some(pool) = &rules.hidden.context_pool {
        pools.reserve_slot(pool, rules.hidden.context_slot);
        let regs = pools.get(pool)?.clone();
        let slot = rules.hidden.context_slot as usize;
        if let Some(rr) = regs.get(slot).cloned() {
            skip_used.push(rr.index);
            hidden.context = Some(rr);
        }
    }
    // ③ 先保留协议输入，参数分配结束后再计算值；不把物理编号当作参数计数。
    if sig.variadic {
        hidden.variadic = crate::variadic::slots(target, rules, binding)?;
        skip_used.extend(hidden.variadic.iter().map(|meta| meta.reg.index));
    }

    // 源位置不受参数序号名单限制。先验证声明，只预留规则要求的固定输入。
    let explicit_sret = sig
        .attrs
        .iter()
        .enumerate()
        .filter(|(_, a)| a.sret)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if explicit_sret.len() > 1 {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: "同一签名只能声明一个 sret 结果指针".into(),
        });
    }
    if let Some(&index) = explicit_sret.first() {
        if !sig
            .params
            .get(index)
            .is_some_and(|(_, ty)| matches!(ty.kind, TyKind::Ptr))
        {
            return Err(AbiError::Unsupported {
                conv: rules.name.clone(),
                what: "sret 属性必须对应指针参数".into(),
            });
        }
        if sig.attrs[index].byval || implicit_sret {
            return Err(AbiError::Unsupported {
                conv: rules.name.clone(),
                what: "sret 参数不能同时声明 byval 或与隐式间接返回共存".into(),
            });
        }
        let pointer = &sig.params[index].1;
        if pointer.size != target.pointer_layout().size {
            return Err(AbiError::Unsupported {
                conv: rules.name.clone(),
                what: "sret 指针对象大小与目标布局不一致".into(),
            });
        }
        if !sig.rets.is_empty() {
            return Err(AbiError::Unsupported {
                conv: rules.name.clone(),
                what: "显式 sret 签名必须为 void 返回；缓冲地址回送由 hidden.sret_echo 表达".into(),
            });
        }
    }

    // ④ 参数。
    let stack_start = crate::stack::frame_offset(&rules.name, rules, 0, 0)?;
    // 参数对齐以调用点 SP 为基准。shadow 先计入，帧基址差只在输出偏移时加上；
    // frame_base 不保证与调用点 SP 具有相同对齐余数（窄槽配高对齐指针尤其如此）。
    let mut stack = StackAlloc::new(
        &rules.name,
        rules.shadow_bytes,
        stack_limit,
        rules.stack.named_slot(),
    )?;
    let pointer_layout = target.pointer_layout();
    let sret_request = explicit_sret
        .first()
        .map(|&index| (&sig.params[index].1, sig.attrs[index]))
        .or_else(|| implicit_sret.then_some((&pointer_layout, DeclAttrs::default())));
    if let Some((pointer, attrs)) = sret_request {
        let rule = sret_rule(rules, pointer, &attrs)?;
        if implicit_sret || matches!(rule.input, crate::SretInput::Fixed(_)) {
            sret_location(
                &mut pools,
                &mut stack,
                &mut hidden,
                &mut skip_used,
                pointer,
                &attrs,
                explicit_sret.first().copied().unwrap_or(0),
            )?;
        }
    }
    // byval（调用方栈上副本）走**独立**的临时区：坐标系从 0 起，与传出参数区无关。
    let mut byval = StackAlloc::new(&rules.name, 0, stack_limit, rules.stack.slot_bytes)?;
    let mut args: Vec<ArgLoc> = Vec::with_capacity(sig.params.len());
    let mut va_area: Option<VaArea> = None;
    for (i, (name, ty)) in sig.params.iter().enumerate() {
        // 在首个未命名实参之前冻结状态；caller 与 callee 必须得到同一初值。
        // 此时隐藏槽已预留，不能事后仅数 args 中实际使用的寄存器。
        if sig.variadic && i == sig.fixed_count {
            let start = pools.va_start(stack.begin_variadic(rules.stack.slot_bytes)?)?;
            va_area = Some(resolved_va(rules, &mut pools, start)?);
        }
        // 变参的**未命名实参**（`i >= fixed_count`）：先看约定有没有给它一份**专属分类**
        // （`variadic_classify`，"变参按整数约定传"，见 RISC-V psABI），再谈
        // `variadic_stack_only` 的"只走栈"；两者都缺 ⇒ 与命名实参同一套。
        let unnamed = sig.variadic && i >= sig.fixed_count;
        let attrs = sig.attr(i);
        let access = va_area
            .as_ref()
            .map(|va| va.arg_rules.access(ty))
            .transpose()
            .map_err(|msg| crate::stack::error(&rules.name, msg))?;
        let stack_rule = access.map(|a| a.stack_rule(rules.stack.slot_bytes));
        stack.variadic_rule = stack_rule;
        // sret 由隐藏规则分类；byval 的类型视图已是对象，必须保留
        // 正常对象分类及钩子结果，不能先按对象分类再改成固定的间接传递。
        let action = if attrs.sret {
            Classification {
                action: ClassAction::Ignore,
                parts: None,
            }
        } else {
            classify(
                &mut pools,
                ty,
                unnamed,
                hooks,
                ClassDir::Param,
                &attrs,
                &skip_used,
            )?
        };
        let classified_copy = matches!(
            action.action,
            ClassAction::Indirect {
                via: IndirectVia::CallerStackCopy
            }
        );
        let declared = access.and_then(|a| a.indirect(u64::from(ty.size)));
        // 栈专用约定已经有按值整块放置；保存区约定的寄存器分块必须有明确分类。
        if !attrs.sret && declared == Some(false) && classified_copy && !rules.variadic_stack_only {
            return Err(crate::stack::error(
                &rules.name,
                "变参需要内联，但寄存器分类只提供了间接表示",
            ));
        }
        // 仅显式声明 variadic_stack_only 的约定强制未命名实参走栈。
        let mut place = if attrs.sret {
            if hidden.sret.is_none() {
                // 先前普通输入也保护其物理别名，条件固定回退不得覆盖它们。
                let mut occupied = skip_used.clone();
                occupied.extend(
                    args.iter()
                        .flat_map(|arg| arg.place.reg_refs().chain(arg.place.indirect_ptr()))
                        .map(|reg| reg.index),
                );
                sret_location(
                    &mut pools,
                    &mut stack,
                    &mut hidden,
                    &mut occupied,
                    ty,
                    &attrs,
                    i,
                )?;
                if let Some(reg) = hidden.sret.as_ref().and_then(PointerLoc::as_reg) {
                    skip_used.push(reg.index);
                }
            }
            let slot = hidden.sret.as_ref().expect("显式 sret 已分配");
            // 形参值就是缓冲地址，入口和调用点只搬指针。Indirect 表示“值在指针
            // 指向的内存中”，会让消费者额外解引用输出缓冲，语义不同。
            let mut place = slot.as_placement();
            if let Placement::Reg { purpose, .. } = &mut place {
                *purpose = Purpose::StructReturn;
            }
            place
        } else if declared.unwrap_or(classified_copy) {
            // 对象副本与地址各有自己的布局。地址复用参数指针分类，包含未命名规则；
            // 强制未命名参数走栈时也只改变地址落点，不把间接对象改成栈上按值对象。
            let size = ty.size;
            let copy_align = crate::plan::caller_copy_alignment(
                rules.stack.caller_copy_min_align,
                ty.align,
                attrs.align.unwrap_or(1),
            );
            let copy_offset = byval.alloc(size, copy_align)?;
            let pointer = target.pointer_layout();
            let mut pointer_action = classify(
                &mut pools,
                &pointer,
                unnamed,
                hooks,
                ClassDir::Param,
                &DeclAttrs::default(),
                &skip_used,
            )?;
            // 地址本身按目标指针分类；有独立保存游标时，地址要进入 va_arg 实际读取的池。
            if !rules.variadic_stack_only
                && let Some(va) = va_area.as_ref()
                && let Some(crate::plan::VariadicAccess::Linear(read)) = access
                && va.arg_rules.int.cursor != va.arg_rules.float.cursor
            {
                let region = if read.cursor == va.arg_rules.int.cursor {
                    &rules.int_pool
                } else if read.cursor == va.arg_rules.float.cursor {
                    &rules.float_pool
                } else {
                    return Err(crate::stack::error(
                        &rules.name,
                        "间接载体游标缺少保存池映射",
                    ));
                };
                match &mut pointer_action.action {
                    ClassAction::Direct { pool, .. } => pool.clone_from(region),
                    _ => {
                        return Err(crate::stack::error(
                            &rules.name,
                            "保存游标需要可单槽承载的地址分类",
                        ));
                    }
                }
            }
            Placement::Indirect {
                pointer: pointer_place(
                    &mut pools,
                    &mut stack,
                    &pointer_action,
                    &skip_used,
                    unnamed && rules.variadic_stack_only,
                )?,
                copy_offset: Some(copy_offset),
            }
        } else if unnamed && rules.variadic_stack_only {
            stack_place(&mut stack, rules, ty, &action.action, attrs.align)?
        } else {
            let p = place_arg(&mut pools, &mut stack, ty, &action, &skip_used, &attrs)?;
            // 对齐已在分配前消费；这里只记录寄存器扩展。
            apply_decl_attrs(p, &attrs)
        };
        if let (Some(va), Some(entry)) = (
            va_area.as_mut(),
            stack_rule.and_then(|r| r.bind(&place, ty)),
        ) {
            // 对齐是载体地址的性质，不是源语言对象或间接副本的自然对齐。
            let base = crate::stack::frame_offset(&rules.name, rules, 0, 0)?;
            let guaranteed = crate::stack::carrier_alignment(&entry, base, rules.stack_align)
                .ok_or_else(|| crate::stack::error(&rules.name, "变参栈载体坐标无效"))?;
            let align = match &mut place {
                Placement::Stack { align, .. }
                | Placement::StackByVal { align, .. }
                | Placement::RegStack { align, .. }
                | Placement::Indirect {
                    pointer: PointerLoc::Stack { align, .. },
                    ..
                } => align,
                _ => {
                    return Err(crate::stack::error(
                        &rules.name,
                        "栈载体与实际落点种类不一致",
                    ));
                }
            };
            if !align.is_power_of_two() {
                return Err(crate::stack::error(&rules.name, "无效的栈载体对齐"));
            }
            *align = (*align).min(guaranteed);
            if attrs.sret {
                let Some(PointerLoc::Stack {
                    offset,
                    align: hidden_align,
                    ..
                }) = &mut hidden.sret
                else {
                    return Err(crate::stack::error(&rules.name, "隐藏地址与实参位置不一致"));
                };
                if *offset != entry.frame {
                    return Err(crate::stack::error(&rules.name, "隐藏地址坐标不一致"));
                }
                *hidden_align = *align;
            }
            va.stack_operands.push(entry);
        }
        let mut register_ty = ty.clone();
        if let Placement::RegStack { split, .. } = &place {
            register_ty.size = *split;
        }
        let regs = place.reg_refs().collect::<Vec<_>>();
        let parts = if matches!(place, Placement::RegStack { .. }) {
            crate::carriers::chunk_parts(&rules.name, &register_ty, &regs)?
        } else {
            crate::carriers::argument_parts(
                target,
                &rules.name,
                &register_ty,
                &regs,
                action.parts.as_deref(),
                attrs.byval,
            )?
        };
        args.push(ArgLoc {
            what: name.clone(),
            index: Some(i),
            size: ty.size,
            place,
            copies: vec![],
            parts,
        });
    }

    if sig.variadic && va_area.is_none() {
        // 定义侧只列命名参数，也覆盖没有任何显式参数的签名。
        let start = pools.va_start(stack.begin_variadic(rules.stack.slot_bytes)?)?;
        va_area = Some(resolved_va(rules, &mut pools, start)?);
    }
    let arg_area_bytes = stack.max;
    let layout = StackLayout {
        align: rules.stack_align,
        slot_bytes: rules.stack.slot_bytes,
        named_slot_bytes: rules.stack.named_slot(),
        named_scalar_placement: rules.stack.named_scalar_placement,
        shadow_bytes: rules.shadow_bytes,
        first_arg_offset: stack_start,
        arg_area_bytes,
        byval_area_bytes: byval.max,
        caller_copy_min_align: rules.stack.caller_copy_min_align,
        red_zone: rules.red_zone,
    };

    // ⑤ callee-saved：只记录池声明的保存义务（按序）。实现不属于调用约定，
    // 后端按实际物理视图选择并验证成对的保存／恢复动作。
    let mut cs_regs: Vec<RegRef> = Vec::new();
    for pool in &rules.callee_saved.pools {
        cs_regs.extend(pools.get(pool)?.clone());
    }
    let callee_saved = CalleeSavedPlan {
        regs: cs_regs,
        includes_fp: rules.callee_saved.includes_fp,
        includes_link: rules.callee_saved.includes_link,
    };
    let topology = target.register_topology();

    // ⑥ 按实际保存位范围求差，不按 ABI index 删除整个物理寄存器。
    let clobbers =
        crate::clobbers::call_clobbers(&topology, target.allocatable_views(), &callee_saved.regs)
            .map_err(|what| AbiError::Unsupported {
            conv: rules.name.clone(),
            what,
        })?;

    // ⑦ 变参区域：**形状是数据**（`hidden.va_list` = 预置名或显式表），引擎只按数据算。
    // 间接结果的隐藏指针已在分类时解析；对象地址生成属于普通 IR lowering。
    // 这里不以旧 frame_addr 标签或固定指针宽度再判定后端能力。

    let callee_pop_bytes = forge_abi_model::resolve_callee_pop(rules.callee_pop, arg_area_bytes);

    if let Some(ty) = ret_view.as_ref() {
        ret_parts[0] = crate::carriers::action_parts(
            target,
            &rules.name,
            ty,
            &ret.reg_refs().collect::<Vec<_>>(),
            ret_action.parts.as_deref(),
        )?;
    }
    let mut plan = AbiPlan {
        conv: rules.name.clone(),
        revision: rules.revision.clone(),
        variadic: sig.variadic,
        position: rules.position,
        args,
        ret,
        ret_parts,
        stack: layout,
        callee_saved,
        hidden,
        clobbers,
        callee_pop_bytes,
        va_area,
        widen_to_bits: rules.extensions.widen_to_bits,
        note: rules.note.clone(),
    };
    crate::stack::validate(&plan, sig, target, rules)?;
    crate::pointers::validate(target, &plan, sig, rules)?;
    crate::clobbers::validate(&plan, &topology)?;
    crate::copies::assign(target, rules, binding, sig, &mut plan)?;
    crate::variadic::finish(target, rules, binding, sig, &mut plan)?;
    Ok(plan)
}

/// 在命名参数边界解析声明，保留尚未消费匿名参数时的游标。
fn resolved_va(
    rules: &AbiRules,
    pools: &mut Pools<'_>,
    start: VaStart,
) -> Result<VaArea, AbiError> {
    let Some(decl) = rules.hidden.va_list.as_ref() else {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: "签名是变参，但约定没有声明 hidden.va_list（`va_list` 的形状）".into(),
        });
    };
    let Some(shape) = decl.resolve() else {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: format!(
                "hidden.va_list 引用了未知的预置形状 `{}`（写内置名，或直接写显式形状表）",
                decl.preset_name().unwrap_or("<explicit>")
            ),
        });
    };
    va_area_from_shape(&rules.name, shape, decl.preset_name(), rules, pools, start)
}

/// **`va_list` 的形状 → 计划里的 `va_area`**（v20 V6）：形状是**数据**，这里只做解析与推导。
///
/// 引擎对"约定叫什么名字"一无所知——名字只在诊断里出现。三件事：
///
/// 1. **字段名 → 下标**：形状里的取参规则按**字段名**引用游标/基址/溢出（可读、可校验），
///    到计划里变成下标（管线按下标算偏移）；
/// 2. **保存区槽表**：槽数与顺序由**绑定的寄存器池**给（ISA 数据：`int_pool` 在前、
///    `float_pool` 紧随其后），槽宽由形状给（psABI 事实）；
/// 3. **上限/步长/初值零点**：一律由槽表推（显式键优先）——
///    - 上限：有符号游标 = 0（数到 0 就完了），否则 = 本类区域**末尾**字节数；
///    - 步长：默认为本类槽宽；溢出指针步长默认为整数槽宽；
///    - 零点：无符号偏移式游标从**本类区域起点**数（SysV 的浮点游标因此从 GP 区之后起算）；
///      有符号式（AAPCS64）从区域**顶端**往下数、基准字段 = 区域顶端。
///
/// 形状写错（字段名不存在、size/align 非法）⇒ 明确报错（fail-closed），不猜、也不套别的形状。
fn va_area_from_shape(
    conv: &str,
    shape: &crate::rules::VaListShape,
    preset: Option<&str>,
    rules: &AbiRules,
    pools: &mut Pools<'_>,
    start: VaStart,
) -> Result<VaArea, AbiError> {
    let bad = |what: String| AbiError::Unsupported {
        conv: conv.to_string(),
        what,
    };
    if shape.size == 0 || shape.align == 0 || !shape.size.is_multiple_of(shape.align) {
        return Err(bad(format!(
            "`va_list` 形状不合法：size = {} / align = {}（都要 > 0，且 size 是 align 的整数倍）",
            shape.size, shape.align
        )));
    }
    let fields: Vec<VaField> = shape
        .fields
        .iter()
        .map(|f| VaField {
            name: f.name.clone(),
            offset: f.offset,
            size: f.size,
        })
        .collect();
    let idx = |name: &str, which: &str| -> Result<usize, AbiError> {
        fields.iter().position(|f| f.name == name).ok_or_else(|| {
            bad(format!(
                "`va_list` 形状的 {which} 引用了不存在的字段 `{name}`（形状里的字段：{}）",
                fields
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            ))
        })
    };
    // 槽宽：形状声明了保存区就按它的 psABI 槽宽；没有保存区时用机器槽宽（栈槽）。
    // **槽宽 0 = 该类不进保存区**（v20 V7）：RISC-V LP64D 的保存区**只有整数寄存器**
    // （定本："fill it with the entry values of all **integer argument registers** not used for
    // named arguments"——变参实参一律按整数约定传），浮点池因此不占槽；否则线性游标会在
    // "整数寄存器之后、栈实参之前"读到一批本不该存在的浮点槽。
    let stack_slot = rules.stack.slot_bytes;
    let (int_slot, float_slot) = shape
        .save
        .map(|d| (d.int_slot, d.float_slot))
        .unwrap_or((stack_slot, stack_slot));
    // 保存区槽表：整数池按序在前、浮点池紧随其后（槽序 = "序言要存谁、存到哪"的权威）。
    let (mut gp_bytes, mut fp_end) = (0u32, 0u32);
    let mut save: Option<VaSaveArea> = None;
    if shape.save.is_some() {
        let mut slots: Vec<VaSaveSlot> = Vec::new();
        let mut off: u32 = 0;
        let bound = crate::stack::limit(conv, &pools.target.pointer_layout())?;
        for (k, (pool, slot)) in [(&rules.int_pool, int_slot), (&rules.float_pool, float_slot)]
            .into_iter()
            .enumerate()
        {
            let Ok(regs) = pools.get(pool) else {
                continue;
            };
            // `slot == 0` ⇒ 该类不进保存区；不能把零改成一字节伪槽。
            if slot == 0 {
                continue;
            }
            for r in regs {
                // 检查真实字节端点，不用饱和游标或再次乘槽数推导区域上限。
                let end = off
                    .checked_add(slot)
                    .filter(|end| *end <= bound)
                    .ok_or_else(|| crate::stack::error(conv, "变参保存区超出目标地址或帧范围"))?;
                slots.push(VaSaveSlot {
                    reg: r.clone(),
                    offset: off,
                    size: slot,
                });
                off = end;
            }
            if k == 0 {
                gp_bytes = off;
            }
        }
        fp_end = off;
        save = Some(VaSaveArea {
            size: off,
            align: int_slot.max(float_slot).max(1),
            frame_offset: shape.save.and_then(|d| d.frame_offset),
            slots,
        });
    }
    let rule = |d: &crate::rules::VaArgDecl, is_fp: bool| -> Result<VaArgRule, AbiError> {
        if !d.align.is_valid() {
            return Err(crate::stack::error(
                &rules.name,
                "va_arg.align 上限必须是非零的 2 的幂",
            ));
        }
        let which = if is_fp { "float_arg" } else { "int_arg" };
        let cursor = idx(&d.cursor, &format!("{which}.cursor"))?;
        let base = d
            .base
            .as_deref()
            .map(|n| idx(n, &format!("{which}.base")))
            .transpose()?;
        let overflow = d
            .overflow
            .as_deref()
            .map(|n| idx(n, &format!("{which}.overflow")))
            .transpose()?;
        let region_start = if is_fp { gp_bytes } else { 0 };
        let region_end = if is_fp { fp_end } else { gp_bytes };
        Ok(VaArgRule {
            slot_placement: d.slot_placement,
            overflow_placement: d.overflow_placement,
            passing: d.passing,
            align: d.align,
            cursor,
            base,
            overflow,
            limit: d.limit.unwrap_or(if d.signed_limit {
                0
            } else {
                u64::from(region_end)
            }),
            signed_limit: d.signed_limit,
            step: d
                .step
                .unwrap_or(if is_fp { float_slot } else { int_slot })
                .max(1),
            overflow_step: d.overflow_step.unwrap_or(int_slot).max(1),
            cursor_origin: if d.signed_limit { 0 } else { region_start },
            cursor_counts_down: d.signed_limit,
        })
    };
    let int_rule = rule(&shape.int_arg, false)?;
    let float_rule = rule(&shape.float_arg, true)?;
    // 聚合规则也**先算好**再进字面量：`fields` 会被移进 `VaArea`，之后再借 `shape` 的字段会撞上
    // "cannot move out of `fields` because it is borrowed"。
    let aggregate_rule = shape
        .aggregate_arg
        .as_ref()
        .map(|d| match d {
            crate::rules::VaAggregateDecl::Linear { rule: decl } => {
                rule(decl, false).map(|rule| VaAggregateArgRule::Linear { rule })
            }
            crate::rules::VaAggregateDecl::LinearWithInlineHomogeneous {
                max_members,
                vector_bytes,
                rule: decl,
            } => rule(decl, false).map(|rule| VaAggregateArgRule::LinearWithInlineHomogeneous {
                vector_bytes: vector_bytes.clone(),
                max_members: *max_members,
                rule,
            }),
            crate::rules::VaAggregateDecl::Eightbyte => Ok(VaAggregateArgRule::Eightbyte),
            crate::rules::VaAggregateDecl::Homogeneous {
                max_members,
                vector_bytes,
                placement,
                indirect_above,
            } => Ok(VaAggregateArgRule::Homogeneous {
                vector_bytes: vector_bytes.clone(),
                placement: *placement,
                max_members: *max_members,
                indirect_above: *indirect_above,
            }),
        })
        .transpose()?;
    Ok(VaArea {
        shape: preset.map(str::to_string),
        size: shape.size,
        align: shape.align,
        stack_only: rules.variadic_stack_only,
        start,
        fields,
        save,
        // "保存区必须与栈实参连续"是**形状数据**（见 `VaSaveDecl::contiguous`）：没有保存区
        // 时无从谈起（那本身就不需要保存区）。
        save_contiguous: shape.save.is_some_and(|d| d.contiguous),
        stack_operands: Vec::new(),
        arg_rules: VaArgRules {
            int: int_rule,
            float: float_rule,
            aggregate: aggregate_rule,
        },
    })
}

/// 分类的**方向**：参数位 / 返回位（两者的规则可以不同，见 `AbiRules::ret_classify`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassDir {
    Param,
    Ret,
}

/// 分类：返回位用 `ret_classify`（**非空即独占**，不再落回参数位规则——返回寄存器与
/// 参数寄存器不是同一批，混用会把返回值放进参数池）；规则顺序即优先级，未命中走 `fallback`。
///
/// 参数位还有第三条轴（v20 V7）：**未命名（变参）实参**可以走 `variadic_classify`
/// （psABI 的"变参实参按整数约定传"，见 [`AbiRules::variadic_classify`]）——`unnamed`
/// 只对 `dir == Param` 有意义。
struct Classification {
    action: ClassAction,
    /// 分类一次产生的完整对象映射，随后只分配物理槽并验证容量。
    parts: Option<Vec<crate::RegisterPart>>,
}

fn classify(
    pools: &mut Pools<'_>,
    ty: &TyView,
    unnamed: bool,
    hooks: Option<&dyn AbiHooks>,
    dir: ClassDir,
    attrs: &DeclAttrs,
    skip_used: &[u32],
) -> Result<Classification, AbiError> {
    let rules = pools.rules;
    let resolve = |action: ClassAction| {
        // 两个间接动作分别描述输入副本与结果缓冲，方向反用没有可交付的对象。
        // 钩子返回的动作同样检查，不能由错误规则制造看似成功的寄存器返回。
        if matches!(
            (&action, dir),
            (
                ClassAction::Indirect {
                    via: IndirectVia::HiddenSret
                },
                ClassDir::Param
            ) | (
                ClassAction::Indirect {
                    via: IndirectVia::CallerStackCopy
                },
                ClassDir::Ret
            )
        ) {
            return Err(AbiError::Unsupported {
                conv: rules.name.clone(),
                what: format!("间接分类动作 {action:?} 不适用于 {dir:?} 方向"),
            });
        }
        if matches!(action, ClassAction::Eightbyte { .. }) {
            let parts = crate::eightbyte::classify(&rules.name, ty)?;
            let action = match &parts {
                None => ClassAction::Stack { align: None },
                Some(parts) if parts.is_empty() => ClassAction::Ignore,
                Some(_) => action,
            };
            return Ok(Classification { action, parts });
        }
        let parts = match &action {
            ClassAction::Direct { mapping, .. } | ClassAction::Pair { mapping, .. } => {
                crate::carriers::classify(&rules.name, ty, *mapping)?
            }
            _ => None,
        };
        Ok(Classification { action, parts })
    };
    if let Some(h) = hooks
        && let Some(a) = h.classify(rules, ty, dir, attrs)
    {
        return resolve(a);
    }
    let list = if dir == ClassDir::Ret && !rules.ret_classify.is_empty() {
        &rules.ret_classify
    } else if unnamed && !rules.variadic_classify.is_empty() {
        // **未命名实参专属分类**（空表 = 用普通 `classify`，即"变参与命名实参同一套"）。
        &rules.variadic_classify
    } else {
        &rules.classify
    };
    for r in list {
        if r.inreg == attrs.inreg && r.when.matches(ty) {
            let classification = resolve(r.do_.clone())?;
            if !r.requires_registers || pools.can_allocate(&classification, ty, skip_used)? {
                return Ok(classification);
            }
        }
    }
    if attrs.inreg {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: format!(
                "inreg 声明缺少适用于 {dir:?} 和 {} 的明确分类规则",
                crate::plan::ty_text(ty)
            ),
        });
    }
    resolve(rules.fallback.clone())
}

/// 将已分类的直接值落到寄存器或栈；间接对象先在参数循环中分离副本与地址。
fn place_arg(
    pools: &mut Pools<'_>,
    stack: &mut StackAlloc,
    ty: &TyView,
    classification: &Classification,
    skip_used: &[u32],
    attrs: &DeclAttrs,
) -> Result<Placement, AbiError> {
    let rules = pools.rules;
    let action = &classification.action;
    let declared_align = attrs.align;
    match action {
        ClassAction::Ignore => Ok(Placement::Ignore),
        ClassAction::Eightbyte {
            int_pool,
            float_pool,
        } => {
            let parts = classification.parts.as_deref().expect("eightbyte 已分类");
            Ok(
                match pools.take_parts(parts, int_pool, float_pool, skip_used)? {
                    Some(mut regs) if regs.len() == 1 => Placement::Reg {
                        reg: regs.remove(0),
                        ext: Extension::None,
                        purpose: Purpose::Normal,
                    },
                    Some(mut regs) if regs.len() == 2 => Placement::RegPair {
                        lo: regs.remove(0),
                        hi: regs.remove(0),
                    },
                    Some(regs) => Placement::RegGroup { regs },
                    None => stack_place(stack, rules, ty, action, declared_align)?,
                },
            )
        }
        ClassAction::Stack { .. } => stack_place(stack, rules, ty, action, declared_align),
        ClassAction::Direct {
            pool,
            slots,
            on_exhaustion,
            start_align,
            mapping,
        } => {
            let n = pools.slot_count(pool, slots, ty)?;
            if n == 0 {
                return Ok(Placement::Ignore);
            }
            let alignment = pools.start_alignment(pool, *start_align, ty)?;
            if let crate::rules::PoolExhaustion::Split { stack_align } = on_exhaustion
                && !attrs.consecutive
            {
                // chunks 按完整对象位模式拆分整数、浮点或聚合；字段／整对象向量
                // 是另一种传递表示。浮点格式必须先由分类器验证，不能按宿主 f64 猜测。
                // 寄存器文件只需提供容量，不限制为 GPR。
                let capacity = pools.register_capacity(pool)?;
                if !(ty.is_int_like() || ty.is_float() || ty.is_aggregate())
                    || *mapping != crate::rules::ObjectMapping::Chunks
                    || !stack_align.is_power_of_two()
                    || n != ty.size.div_ceil(capacity)
                {
                    return Err(crate::stack::error(
                        &rules.name,
                        "分槽参数要求 chunks 标量／聚合对象和有效栈尾对齐",
                    ));
                }
                if let Some(regs) = pools.take_aligned(pool, n as usize, skip_used, alignment)? {
                    return Ok(match regs.as_slice() {
                        [reg] => Placement::Reg {
                            reg: reg.clone(),
                            ext: Extension::None,
                            purpose: Purpose::Normal,
                        },
                        [lo, hi] => Placement::RegPair {
                            lo: lo.clone(),
                            hi: hi.clone(),
                        },
                        _ => Placement::RegGroup { regs },
                    });
                }
                let mut regs = Vec::new();
                while regs.len() < n as usize
                    && let Some(mut next) = pools.take_aligned(
                        pool,
                        1,
                        skip_used,
                        if regs.is_empty() { alignment } else { 1 },
                    )?
                {
                    regs.push(next.remove(0));
                }
                // 固定寄存器可能打断连续组，但逐槽策略仍可取够全部载体。
                // 此时没有栈尾，不能继续扣除对象大小或制造零长度 RegStack。
                if regs.len() == n as usize {
                    return Ok(match regs.as_slice() {
                        [reg] => Placement::Reg {
                            reg: reg.clone(),
                            ext: Extension::None,
                            purpose: Purpose::Normal,
                        },
                        [lo, hi] => Placement::RegPair {
                            lo: lo.clone(),
                            hi: hi.clone(),
                        },
                        _ => Placement::RegGroup { regs },
                    });
                }
                // 没有寄存器前缀时，传递的是完整对象。不能将尾部的低对齐套到
                // 整对象上：例如已有一个栈参数后，双字对象可能还需要对齐填充。
                if regs.is_empty() {
                    return stack_place(stack, rules, ty, action, declared_align);
                }
                let split = u32::try_from(regs.len()).unwrap() * capacity;
                let mut tail = ty.clone();
                tail.size -= split;
                tail.align = *stack_align;
                let place = stack_place(
                    stack,
                    rules,
                    &tail,
                    &ClassAction::Stack {
                        align: Some(*stack_align),
                    },
                    declared_align,
                )?;
                let (offset, size, align) = match place {
                    Placement::Stack {
                        offset,
                        size,
                        align,
                    }
                    | Placement::StackByVal {
                        offset,
                        size,
                        align,
                    } => (offset, size, align),
                    _ => unreachable!("chunks 尾部必须是内联栈对象"),
                };
                return Ok(Placement::RegStack {
                    regs,
                    split,
                    offset,
                    size,
                    align,
                });
            }
            // consecutive 禁止拆分，但不猜测失败后的池游标。Exhaust 仍关闭池；
            // Preserve 和 Split 的整组失败均保持事务式分配的原游标。
            match pools.take_argument(pool, n as usize, skip_used, *on_exhaustion, alignment)? {
                Some(mut regs) if regs.len() == 1 => Ok(Placement::Reg {
                    reg: regs.remove(0),
                    ext: Extension::None,
                    purpose: Purpose::Normal,
                }),
                Some(mut regs) if regs.len() == 2 => Ok(Placement::RegPair {
                    lo: regs.remove(0),
                    hi: regs.remove(0),
                }),
                Some(regs) => Ok(Placement::RegGroup { regs }),
                None => stack_place(stack, rules, ty, action, declared_align),
            }
        }
        ClassAction::Pair { lo, hi, .. } => {
            match pools.take_pair(lo, hi, skip_used)? {
                Some((l, h)) => Ok(Placement::RegPair { lo: l, hi: h }),
                // Pair 表达事务式双池分配；寄存器/栈拆分需要独立的分类策略。
                _ => stack_place(stack, rules, ty, action, declared_align),
            }
        }
        ClassAction::Indirect { .. } => Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: "间接对象的地址不能再次按间接对象传递".into(),
        }),
    }
}

/// 直接值的栈落点；对象大小、对齐与 ABI 槽占用分别计算。
fn stack_place(
    stack: &mut StackAlloc,
    rules: &AbiRules,
    ty: &TyView,
    action: &ClassAction,
    declared_align: Option<u32>,
) -> Result<Placement, AbiError> {
    let align = match action {
        ClassAction::Stack { align: Some(a), .. } => (*a).max(1),
        _ => ty.align.max(1),
    }
    .max(declared_align.unwrap_or(1));
    let off = stack.alloc(ty.size.max(1), align)?;
    // 游标使用调用点 SP 坐标（包含 shadow）；此处只转换到被调方 frame_base。
    // 调用发射减 first_arg_offset 恢复精确传出偏移，不能丢弃对齐填充。
    let offset = crate::stack::frame_offset(&rules.name, rules, off, stack.max)?;
    // 聚合 ⇒ 按值整块（发射形态与标量不同，见 `Placement::StackByVal`）
    Ok(if matches!(ty.kind, crate::ty::TyKind::Aggregate { .. }) {
        Placement::StackByVal {
            offset,
            size: ty.size.max(1),
            align,
        }
    } else {
        Placement::Stack {
            offset,
            size: ty.size.max(1),
            align,
        }
    })
}

fn sret_rule<'a>(
    rules: &'a AbiRules,
    pointer: &TyView,
    attrs: &DeclAttrs,
) -> Result<&'a crate::SretRule, AbiError> {
    rules
        .hidden
        .sret_rule(pointer, attrs)
        .ok_or_else(|| AbiError::Unsupported {
            conv: rules.name.clone(),
            what: format!(
                "hidden.sret 没有匹配 {} 字节指针、inreg={} 的规则",
                pointer.size, attrs.inreg
            ),
        })
}

fn sret_fixed(
    pools: &mut Pools<'_>,
    location: &crate::PoolSlot,
    skip_used: &mut Vec<u32>,
) -> Result<PointerLoc, AbiError> {
    let reg = pools
        .get(&location.pool)?
        .get(location.slot as usize)
        .cloned()
        .ok_or_else(|| AbiError::Unsupported {
            conv: pools.rules.name.clone(),
            what: format!(
                "hidden.sret.input 池 `{}` 没有第 {} 个槽",
                location.pool, location.slot
            ),
        })?;
    crate::pointers::register(pools.target, &pools.rules.name, &reg)?;
    if used_view(pools.target, skip_used, &reg) {
        return Err(AbiError::Unsupported {
            conv: pools.rules.name.clone(),
            what: "sret 输入与已占用的物理输入视图冲突".into(),
        });
    }
    pools.reserve_slot(&location.pool, location.slot);
    skip_used.push(reg.index);
    Ok(PointerLoc::Reg(reg))
}

/// 显式栈策略与耗尽回退共用完整指针布局，不以对象对齐或槽宽替代。
fn sret_stack(
    stack: &mut StackAlloc,
    rules: &AbiRules,
    pointer: &TyView,
    align: Option<u32>,
) -> Result<PointerLoc, AbiError> {
    let align = pointer.align.max(align.unwrap_or(1));
    let offset = stack.alloc(pointer.size, align)?;
    Ok(PointerLoc::Stack {
        offset: crate::stack::frame_offset(&rules.name, rules, offset, stack.max)?,
        size: pointer.size,
        align,
    })
}

/// 显式与隐式地址共用实际池游标、整指针布局和独立的回送义务。
fn sret_location(
    pools: &mut Pools<'_>,
    stack: &mut StackAlloc,
    hidden: &mut HiddenSlots,
    skip_used: &mut Vec<u32>,
    pointer: &TyView,
    attrs: &DeclAttrs,
    arg_index: usize,
) -> Result<PointerLoc, AbiError> {
    let rules = pools.rules;
    let rule = sret_rule(rules, pointer, attrs)?;
    let input = match &rule.input {
        crate::SretInput::Fixed(location) => sret_fixed(pools, location, skip_used)?,
        crate::SretInput::Stack { align } => sret_stack(stack, rules, pointer, *align)?,
        crate::SretInput::SourceParameter {
            pool,
            start_align,
            on_exhaustion,
            fallback,
        } => {
            let cursors = pools.cursors.clone();
            let shared_cursor = pools.shared_cursor;
            let alignment = pools.start_alignment(pool, *start_align, pointer)?;
            let candidate = pools
                .take_aligned(pool, 1, skip_used, alignment)?
                .and_then(|mut regs| regs.pop())
                .filter(|reg| crate::pointers::register(pools.target, &rules.name, reg).is_ok());
            if let Some(reg) = candidate {
                skip_used.push(reg.index);
                PointerLoc::Reg(reg)
            } else {
                // 容量不足不能提交部分指针；池状态只按声明的耗尽策略更新。
                pools.cursors = cursors;
                pools.shared_cursor = shared_cursor;
                if *on_exhaustion == crate::rules::PoolExhaustion::Exhaust {
                    let end = pools.get(pool)?.len().max(pools.cursor(pool));
                    pools.set_cursor(pool, end);
                }
                match fallback {
                    crate::SretFallback::Fixed(location) => sret_fixed(pools, location, skip_used)?,
                    crate::SretFallback::Stack { align } => {
                        sret_stack(stack, rules, pointer, *align)?
                    }
                    crate::SretFallback::Reject => {
                        return Err(AbiError::PoolExhausted {
                            conv: rules.name.clone(),
                            arg: arg_index,
                            pool: pool.clone(),
                        });
                    }
                }
            }
        }
    };
    // 回送只有实际选中此策略时生效，且不占用户参数位置。
    let echo = rule
        .echo
        .as_ref()
        .map(|location| {
            let output = pools
                .get(&location.pool)?
                .get(location.slot as usize)
                .cloned()
                .ok_or_else(|| AbiError::Unsupported {
                    conv: rules.name.clone(),
                    what: format!(
                        "hidden.sret.echo 池 `{}` 没有第 {} 个槽",
                        location.pool, location.slot
                    ),
                })?;
            crate::pointers::register(pools.target, &rules.name, &output)?;
            Ok::<_, AbiError>(output)
        })
        .transpose()?;
    hidden.sret = Some(input.clone());
    hidden.sret_echo = echo;
    Ok(input)
}

/// 查询已占用视图对应的物理资源，目录下标仅用于回查目标声明。
fn used_view(target: &dyn AbiTarget, used: &[u32], reg: &RegRef) -> bool {
    let topology = target.register_topology();
    used.iter().any(|&i| {
        topology.conflicts(
            forge_ir::PReg::new(target.reg_slot(i), target.reg_class(i)),
            reg.preg(),
        )
    })
}

/// 指针与副本分别分配：规则指定的池耗尽后仍必须为指针保留传出栈空间。
fn pointer_place(
    pools: &mut Pools<'_>,
    stack: &mut StackAlloc,
    classification: &Classification,
    skip_used: &[u32],
    force_stack: bool,
) -> Result<PointerLoc, AbiError> {
    let rules = pools.rules;
    let pointer = pools.target.pointer_layout();
    if !matches!(pointer.kind, TyKind::Ptr) || pointer.size == 0 || !pointer.align.is_power_of_two()
    {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: "ABI 指针布局无效".into(),
        });
    }
    if matches!(
        classification.action,
        ClassAction::Indirect { .. } | ClassAction::Ignore
    ) {
        return Err(AbiError::Unsupported {
            conv: rules.name.clone(),
            what: "间接对象地址必须分类为直接指针或栈值".into(),
        });
    }
    // 复用普通参数选槽、对齐与耗尽策略，避免间接地址维护第二套池游标。
    let cursor = pools.cursors.clone();
    let shared_cursor = pools.shared_cursor;
    let place = if force_stack {
        stack_place(
            stack,
            rules,
            &pointer,
            &classification.action,
            Some(pointer.align),
        )?
    } else {
        place_arg(
            pools,
            stack,
            &pointer,
            classification,
            skip_used,
            &DeclAttrs {
                align: Some(pointer.align),
                ..Default::default()
            },
        )?
    };
    match place {
        Placement::Reg { reg, .. } => {
            if crate::pointers::register(pools.target, &rules.name, &reg).is_ok() {
                return Ok(PointerLoc::Reg(reg));
            }
            // 容量不足等同于整指针取槽失败；按规则保留或耗尽选中的池。
            pools.cursors = cursor;
            pools.shared_cursor = shared_cursor;
            if let ClassAction::Direct {
                pool,
                on_exhaustion: crate::rules::PoolExhaustion::Exhaust,
                ..
            } = &classification.action
            {
                let end = pools.get(pool)?.len().max(pools.cursor(pool));
                pools.set_cursor(pool, end);
            }
        }
        Placement::Stack {
            offset,
            size,
            align,
        } => {
            return Ok(PointerLoc::Stack {
                offset,
                size,
                align,
            });
        }
        _ => {
            return Err(AbiError::Unsupported {
                conv: rules.name.clone(),
                what: "间接对象地址需要单个完整寄存器或完整栈落点".into(),
            });
        }
    }
    let Placement::Stack {
        offset,
        size,
        align,
    } = stack_place(
        stack,
        rules,
        &pointer,
        &classification.action,
        Some(pointer.align),
    )?
    else {
        unreachable!("指针布局只能产生标量栈落点")
    };
    Ok(PointerLoc::Stack {
        offset,
        size,
        align,
    })
}

/// 对齐在分配前消费；分配后只记录寄存器扩展，不能只改元数据而不移动栈落点。
fn apply_decl_attrs(p: Placement, attrs: &DeclAttrs) -> Placement {
    let ext = attrs.extension();
    match p {
        Placement::Reg { reg, purpose, .. } => Placement::Reg { reg, ext, purpose },
        Placement::RegPair { lo, hi } => Placement::RegPair { lo, hi },
        Placement::RegGroup { regs } => Placement::RegGroup { regs },
        other => other,
    }
}
