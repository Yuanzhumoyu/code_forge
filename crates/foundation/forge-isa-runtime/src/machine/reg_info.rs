//! TargetRegInfo — 物理寄存器文件描述。
//!
//! 与 ABI 分离，因为寄存器文件结构（名称、数量、宽度）独立于调用约定。

use forge_ir::{FrameAccess, PhysReg, RegClass, TypeId, TypeStore};

/// 后端声明的具名寄存器视图。表位置用于 ABI 选择，physical 用于编码；
/// 两者互不推导，允许稀疏编号、非主类视图和任意目标位宽。
#[derive(Clone, Debug)]
pub struct RegisterView {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub physical: forge_ir::PReg,
    /// 固定用途（平台寄存器、SP/FP 等），ABI 参数池不得占用。
    /// scratch 和分配数量上限仅限制长期值分配，不能改变调用约定的参数序列。
    pub pinned: bool,
    /// 是否允许分配器长期持有值；与 ABI 是否可以引用该视图独立。
    pub allocatable: bool,
}

/// 物理寄存器文件描述。
///
/// 为寄存器分配器提供寄存器资源信息。
pub trait TargetRegInfo: Send + Sync + 'static {
    type Reg: PhysReg;

    /// 完整具名视图目录，包含不可分配但可由 ABI 明确引用的视图。
    /// 必须由后端提供；默认 GPR/FP 两区会遗漏新增文件，故不提供回退。
    fn register_views(&self) -> Vec<RegisterView>;

    /// 编码视图及无独立编码名的分配视图必须全部声明其值范围与写入范围。
    fn register_topology(&self) -> forge_ir::RegTopology;

    /// 链接寄存器同样由后端声明，不按 ISA 名称或寄存器惯例猜测。
    fn link_register(&self) -> Option<forge_ir::PReg>;

    /// 通用寄存器数量。
    fn num_gp_regs(&self) -> u32;
    /// 浮点/向量寄存器数量。
    fn num_fp_regs(&self) -> u32;

    /// 寄存器编号 → **汇编文本里的拼写**（v27 M2.5/S2：内联 asm 替换占位符要用）。
    ///
    /// 缺省 `None`（非 DSL 后端/测试替身）。调用方必须按"拿不到就 fail-closed"处理，
    /// **不许**自己拼名字（拼错会变成"汇编器解析失败"，错误离现场很远）。
    /// **必须带类**：`PhysReg::to_index` 在"多宽度视图"的 ISA 上**跨组冲突**
    /// （x86 的 `AL` 与 `RAX` 都是编号 0），只按编号查会返回错的名字——v27 的
    /// 守卫测试 `reg_name_table` 就是这么抓到第一版的错。
    fn reg_name(&self, _reg: u32, _class: RegClass) -> Option<&'static str> {
        None
    }

    /// 汇编拼写 → 寄存器编号（v27 M2.5/S2b：内联 asm 的**显式寄存器名** `in("rcx")`）。
    ///
    /// 缺省 `None`（非 DSL 后端/测试替身）⇒ 调用方 fail-closed。带 `class` 是因为
    /// "拼写"在不同类里可能重名（x86 的 `al`/`rax` 在各自组内都叫得响）。
    fn reg_by_name(&self, _name: &str, _class: RegClass) -> Option<u32> {
        None
    }

    /// 寄存器类表（ISA 声明）：**分配器类表的唯一来源**。
    ///
    /// 未声明的类不产生分配能力。手写后端与 DSL 后端遵守同一契约，
    /// 空表表示无可分配资源，编译器不得擅自补 GPR/FP 两区。
    fn register_classes(&self) -> Vec<super::isa_info::RegisterClassInfo>;

    /// 查询具备指定能力标签的所有寄存器类（如地址/数据分离架构区分 `Address` 与 `Value`）。
    fn classes_with_capability(&self, capability: super::isa_info::RegCapability) -> Vec<RegClass> {
        self.register_classes()
            .into_iter()
            .filter(|info| info.capabilities.contains(&capability))
            .map(|info| info.reg_class)
            .collect()
    }

    /// 若指定寄存器类由相邻成员寄存器配对组成，返回其成员寄存器组名称。
    fn pair_member_class(&self, class: RegClass) -> Option<&'static str> {
        self.register_classes()
            .into_iter()
            .find(|info| info.reg_class == class)
            .and_then(|info| info.pair_of)
    }

    /// 普通 reg 消费目标整数值池；受限类和修饰符由后端追加声明。
    fn asm_register_classes(&self) -> Vec<super::inline_asm::AsmRegisterClass> {
        let carrier = self.value_gpr_class();
        vec![super::inline_asm::AsmRegisterClass {
            name: "reg",
            carrier,
            spelling: carrier,
            max_bits: carrier.bits(),
            slots: self.allocatable_gp_order(),
            modifiers: Vec::new(),
        }]
    }

    /// ISA 默认整数值类（lowering 中 alloc_xreg 的默认目标类）。
    /// 元数据驱动：由 DSL 从 `[meta].default_gpr_width` / 最宽 `[reg.gpr<N>]`
    /// 组生成；trait 缺省回退 GPR64（历史值）。
    fn default_gpr_class(&self) -> RegClass {
        RegClass::GPR64
    }

    /// ISA 默认浮点值类（ABI/SSE 占位基准）。
    /// 元数据驱动：由 DSL 从 `[meta].default_fpr_width` / `[reg.fpr16]`（XMM 基准）
    /// / 最宽 FPR 组生成；trait 缺省回退 FPR64。
    fn default_fpr_class(&self) -> RegClass {
        RegClass::FPR64
    }

    /// 地址/指针类（MemRef base/index、`lea`、sp/fp、帧地址计算）。
    /// 元数据驱动：DSL 从 `[meta].addr_width` 或主 GPR 组派生；缺省 = 主整数值类。
    fn addr_class(&self) -> RegClass {
        self.default_gpr_class()
    }

    /// 宿主「整数值寄存器池」类（值 XReg / 零值 / 临时 vreg 的默认类）。
    /// 与 `addr_class` 分离：1 字节 ISA 可让值池 = 地址池，但二者的*用途*
    /// 不同（地址类不得用于承载宽整数值）。缺省 = 主整数值类（历史 GPR64）。
    fn value_gpr_class(&self) -> RegClass {
        self.default_gpr_class()
    }

    /// 宿主「浮点值寄存器池」类。**缺省 FPR(8)**（= 历史 `FPR64`：f64 值池宽），
    /// **不等于** `default_fpr_class()`——后者是 ABI/SSE 占位基准（x86 = FPR(16)
    /// = XMM）。元数据驱动：DSL 从 `[meta].value_fpr_width` 生成。
    fn value_fpr_class(&self) -> RegClass {
        RegClass::FPR(64)
    }

    /// ABI 栈槽单位（字节）：alloca/聚合拆分/传参栈槽/spill 槽对齐。
    /// 元数据驱动：DSL 从 `[meta].slot_bytes` 或地址类宽度派生（x86 = 8）。
    fn slot_bytes(&self) -> u16 {
        self.addr_class().bytes()
    }

    /// 向量类的字节档位（升序）。未声明表示没有向量分配能力。
    fn vector_tiers(&self) -> &[u16] {
        &[]
    }

    /// **>16 字节的宽向量档位**（升序；空 = 只用 ≤16B 的向量）。
    ///
    /// 本 ISA 谱申报能编的档位（`[meta].vector_tiers`）∩ **本机能执行**的上界
    /// （由后端在 `HostAbi::with_wide_vector_limit` 中声明）——由 ISA 后端答。
    ///
    /// 为什么要有这一条（v23 M3）：通用管线里曾经**直接**写 `avx512_available()`
    /// （"64 字节向量需 AVX-512F"），等于让与 ISA 无关的管线认识 x86 的能力名。
    /// 现在通用管线只问"这台机器能编/能跑多宽的定宽向量"，能力名留在各后端声明文件内。
    ///
    /// 缺省 `&[]`（不声明 ⇒ 通用管线对 >16B 定宽向量 fail-closed，不静默降级）。
    fn wide_vector_bytes(&self) -> &'static [u16] {
        &[]
    }

    /// 类型 → 寄存器类；`None` = 本 ISA 无法承载该类型（调用方必须报
    /// `Unsupported`，**不得**静默降级到某个宽度缺省）。
    /// 动态标量从类型库读取类别和位宽，内建类型使用静态操作类。
    /// DSL 生成的实现：① 先查 `[types]` 显式映射（ISA 数据，可表达软浮点
    /// `f64 = "gpr8"`、1 字节地址 `ptr = "gpr1"` 等非常规映射）；② 再走
    /// `class_for_type_in_pool`（族 + 值池宽 + 寄存器文件存在性）。
    /// 类型编号只在所属类型库中有效；动态类型必须以完整类别和位宽参与准入。
    fn class_for_type(&self, ty: TypeId, types: &TypeStore) -> Option<RegClass> {
        Some(scalar_class(ty, types).unwrap_or_else(|| RegClass::from_type_id(ty)))
    }

    /// `[types]` 显式类型→类映射（ISA 数据）。**lowering 必须与
    /// `class_for_type` 用同一份映射**（否则门放行、lowering 却按别的类分配）。
    /// 缺省空 = 只用 `RegClass::from_type_id` 的族/宽度规则。
    fn type_map(&self) -> &'static [(TypeId, RegClass)] {
        &[]
    }

    /// 寄存器类的字节宽度（从 ISA TOML [reg_classes] 读取）。
    /// 默认使用 `RegClass::bytes()`（payload 是位宽，字节宽由它派生）。
    fn reg_class_width(&self, class: RegClass) -> u8 {
        class.bytes() as u8
    }

    /// 栈指针寄存器。
    fn sp_reg(&self) -> FrameAccess<Self::Reg>;
    /// 帧指针寄存器（None 表示 ISA 不使用帧指针）。
    fn fp_reg(&self) -> Option<Self::Reg>;

    /// 通用寄存器分配优先级顺序（靠前的优先分配）。
    /// 排除 SP、FP、spill scratch 与 `[abi].reserved`（DSL 生成的实现；
    /// callee-saved 仍可分配——跨调用由 prologue/epilogue 保存）。
    fn allocatable_gp_order(&self) -> Vec<u32>;

    /// 浮点寄存器分配优先级顺序。
    fn allocatable_fp_order(&self) -> Vec<u32>;

    /// 溢出临时寄存器的物理号和类；同号的 GPR/FPR 不共享存储，禁止跨类猜测。
    fn scratch_regs(&self) -> Vec<forge_ir::PReg>;

    /// 被调用者保存的寄存器索引列表。
    fn callee_saved(&self) -> Vec<u32>;

    /// 帧为 callee-saved 预留的**推入槽数**（**机器事实**，v20 A6）：与「哪些寄存器必须
    /// 保住」（约定，来自 plan/绑定）分开——生成期 `__cs_bytes` 与 fp-outside 的推补偿用它。
    /// 缺省 = `callee_saved()` 的长度（手工后端/测试替身无需实现）。
    fn callee_save_slots(&self) -> u32 {
        self.callee_saved().len() as u32
    }
}

/// 动态标量与指令选择共用类型事实；浮点格式仍由原 TypeId 保留，不因同宽改写。
/// 内建类型已有静态操作类；动态类型不能落到 from_type_id 的默认整数类。
pub fn scalar_class(ty: TypeId, types: &TypeStore) -> Option<RegClass> {
    if ty.builtin_scalar_bits().is_some() {
        return None;
    }
    let bits = u16::try_from(types.scalar_bits(ty)?).ok()?;
    if types.is_float(ty) {
        Some(RegClass::FPR(bits))
    } else if types.is_int(ty) {
        Some(RegClass::GPR(bits))
    } else {
        None
    }
}

/// 类型 → 寄存器类，并按 ISA **值池宽度 + 寄存器文件存在性**做 fail-closed
/// 校验（2026-09-12 去「宽度寄存器写死」）：DSL 生成的 `RegInfo::class_for_type`
/// 与宿主编译入口共用本函数。
///
/// 规则：
/// - 整数族（GPR，含 bool/ptr）：类宽 ≤ `gpr_pool.width()`，否则 `None`；
///   （更窄的 GPR 类在值语义上是合法视图，故不要求存在同名宽度组）
/// - 浮点族（FPR）：`fpr_pool` 为 `None`（ISA 未声明任何浮点寄存器组）→ `None`；
///   否则类宽 ≤ `fpr_pool.width()`；
/// - 向量：按目标声明的独立向量能力，再按
///   字节数夹到 `vector_tiers` 中**最小的 ≥ 请求值**的档位；超过最大档则拒绝；
/// - `KReg`：原样通过。
///
/// 返回 `None` 的调用方必须报 `Unsupported`（点名类型与值池宽度），
/// **不得**回退到某个宽度缺省（1 字节寄存器 ISA 上把 i64 放进 GPR(8)、或把 f64
/// 放进根本不存在的 FPR(8)，都是"生成成功但语义错误"）。
pub fn class_for_type_in_pool(
    ty: TypeId,
    types: &TypeStore,
    gpr_pool: RegClass,
    fpr_pool: Option<RegClass>,
    vector_tiers: &[u16],
) -> Option<RegClass> {
    // `void` 不承载值，也就没有寄存器：`from_type_id(VOID)` 的兜底是 GPR(8)，
    // 那是历史缺省，不能让 void 看起来像"8 位值"（墓碑值 / 无返回值）。
    if ty == TypeId::VOID {
        return None;
    }
    // 布尔谓词占用目标整数值载体；单个有效位不意味着八字节物理寄存器。
    if ty == TypeId::BOOL {
        return Some(gpr_pool);
    }
    match scalar_class(ty, types).unwrap_or_else(|| RegClass::from_type_id(ty)) {
        RegClass::GPR(w) => (w <= gpr_pool.bits()).then_some(RegClass::GPR(w)),
        RegClass::FPR(w) => {
            let pool = fpr_pool?;
            (w <= pool.bits()).then_some(RegClass::FPR(w))
        }
        RegClass::VEC(_) => {
            // 向量与浮点是否共享存储由拓扑回答，不能用浮点值池是否存在作为向量门槛。
            // 请求的完整向量大小来自所属类型库，不能把未知编号视为零字节向量。
            // `vector_tiers` 是**字节**档位（[meta].vector_tiers 的口径），
            // 所以夹取用字节，构造 RegClass 时再换算回位。
            let bytes = u16::try_from(types.size_bytes(ty)).ok()?;
            let tier = vector_tiers
                .iter()
                .copied()
                .filter(|t| *t != 0 && *t >= bytes)
                .min()?;
            Some(RegClass::VEC(tier.checked_mul(8)?))
        }
        RegClass::KReg(w) => Some(RegClass::KReg(w)),
        RegClass::Custom { id, bits } => Some(RegClass::Custom { id, bits }),
    }
}

/// 类型的可读名（错误信息用；`TypeId` 的 `Debug` 只有裸编号 `TypeId(5)`，而
/// 值池拒绝信息必须点名 `i64` 这类类型名才可操作）。
pub fn type_label(ty: TypeId) -> String {
    match ty {
        TypeId::VOID => "void".into(),
        TypeId::BOOL => "bool".into(),
        TypeId::I8 => "i8".into(),
        TypeId::I16 => "i16".into(),
        TypeId::I32 => "i32".into(),
        TypeId::I64 => "i64".into(),
        TypeId::F32 => "f32".into(),
        TypeId::F64 => "f64".into(),
        TypeId::PTR => "ptr".into(),
        TypeId::I128 => "i128".into(),
        TypeId::F16 => "f16".into(),
        TypeId::F128 => "f128".into(),
        TypeId::V64 => "v64".into(),
        TypeId::V128 => "v128".into(),
        TypeId::V256 => "v256".into(),
        TypeId::V128_I32 => "v128_i32".into(),
        TypeId::V128_F64 => "v128_f64".into(),
        TypeId::V128_I16 => "v128_i16".into(),
        TypeId::V128_I8 => "v128_i8".into(),
        TypeId::V128_I64 => "v128_i64".into(),
        TypeId::V64_I32 => "v64_i32".into(),
        TypeId::V64_I64 => "v64_i64".into(),
        TypeId::V64_F64 => "v64_f64".into(),
        TypeId::V256_I32 => "v256_i32".into(),
        TypeId::V256_F64 => "v256_f64".into(),
        TypeId::V256_I64 => "v256_i64".into(),
        TypeId::V64_I16 => "v64_i16".into(),
        TypeId::V64_I8 => "v64_i8".into(),
        other => format!("{other:?}"),
    }
}

/// 取升序档位表 `tiers` 中 **≤ `limit`** 的最长前缀（`&'static` ⇒ 生成物可直接返回）。
///
/// 用途（v23 M3）：ISA 后端把**谱申报的宽向量档位**与本机能力上界相交，得到
/// [`TargetRegInfo::wide_vector_bytes`]——通用管线因此只认"能跑多宽"，不认识任何
/// 具体能力名（`avx*`/`sve`/…）。
pub fn wide_vectors_upto(tiers: &'static [u16], limit: u16) -> &'static [u16] {
    let n = tiers.iter().take_while(|t| **t <= limit).count();
    &tiers[..n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_use_independent_capacity_without_truncation_or_overflow() {
        let gpr = RegClass::GPR(16);
        let types = TypeStore::new();
        assert_eq!(
            class_for_type_in_pool(TypeId::V128, &types, gpr, None, &[32, 16]),
            Some(RegClass::VEC(128))
        );
        assert_eq!(
            class_for_type_in_pool(TypeId::V256, &types, gpr, None, &[16]),
            None
        );
        assert_eq!(
            class_for_type_in_pool(TypeId::V128, &types, gpr, None, &[u16::MAX]),
            None
        );
        assert_eq!(
            class_for_type_in_pool(TypeId::F32, &types, gpr, None, &[16]),
            None
        );
    }

    #[test]
    fn dynamic_float_carriers_share_type_facts_with_lowering() {
        for (bits, format) in [
            (16, forge_ir::ir::types::FloatFmt::new(7, 8)),
            (32, forge_ir::ir::types::FloatFmt::new(7, 24)),
            (64, forge_ir::ir::types::FloatFmt::new(7, 56)),
        ] {
            let types = forge_ir::TypeContext::new();
            let ty = types.float_ty_fmt(format);
            let store = types.borrow();
            let expected = RegClass::FPR(bits);
            // 同宽只允许相同的物理载体，不抹除原浮点格式或授予数值运算能力。
            assert_eq!(
                class_for_type_in_pool(ty, &store, RegClass::GPR(8), Some(expected), &[]),
                Some(expected)
            );
            assert_eq!(
                class_for_type_in_pool(ty, &store, RegClass::GPR(64), None, &[]),
                None
            );
            assert_eq!(
                class_for_type_in_pool(
                    ty,
                    &store,
                    RegClass::GPR(64),
                    Some(RegClass::FPR(bits / 2)),
                    &[]
                ),
                None
            );
            let mut lowering = crate::LowerCtx::new();
            lowering.type_store = Some(store.clone());
            assert_eq!(lowering.reg_class_for(&ty), expected);
            assert_eq!(store.get(ty), &forge_ir::TypeEntry::Float { fmt: format });
        }
    }
}
