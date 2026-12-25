//! RegAllocConfig — 寄存器分配器配置。
//!
//! 从 TargetRegInfo 构建，ISA 无关。

use forge_ir::*;
pub use forge_isa_runtime::machine::frame::SpillLayout;
use std::collections::HashMap;
use std::sync::Arc;

/// 寄存器分配器配置 — ISA 特定的分配参数。
///
/// 由 `CompilerState::build_regalloc_config()` 从 `TargetRegInfo` 构建。
#[derive(Clone, Debug)]
pub struct RegAllocConfig {
    /// 后端物理资源描述；值类或编码号自身不决定别名关系。
    pub topology: Arc<RegTopology>,
    /// 当前函数的显式诊断快照；独立分配器调用也不隐式读取环境。
    pub diagnostics: crate::pipeline::trace::FunctionDiagnostics,
    /// 所有寄存器类及其分配参数
    pub classes: Arc<HashMap<RegClass, ClassConfig>>,

    /// 栈指针物理视图；保留关系来自拓扑，不能假设它与整数类同号。
    pub sp_reg: Option<PReg>,
    /// 帧指针物理视图（可选）。
    pub fp_reg: Option<PReg>,

    /// callee-saved 寄存器：**(类, 该类内的号)** 一张表（v23 M5 的 C4 收口）。
    ///
    /// 以前是两份平行列表（主 GPR 类一份、主 FPR 类一份），消费端两处都**只比号不比类**：
    /// `pop_free` 的"优先用 callee-saved"因此会让 GPR 号与 FPR 号互相误判（arm64 的 V8 与
    /// X8 同号）；保存集那一侧又各写一遍扫描逻辑。合成一张表之后，① 偏好过滤是 `(类, 号)`
    /// 精确匹配。实际保存义务与槽位由帧布局中的 SavedRegisters 统一给出，
    /// 不在分配器里按整数／浮点类别再构造另一份保存表。
    pub callee_saved: Vec<(RegClass, u32)>,

    /// 本函数是否为**叶子**（函数体内没有 `call`）。
    ///
    /// 叶子没有跨调用的存活约束：优先分配 caller-saved 视图，分配后的帧布局再
    /// 只保存实际用到的 callee-saved（见 `frame_layout::saved_registers_for_used`）。
    /// 非叶子保持既有的 callee-saved 优先——跨调用值落在不会被调用破坏的寄存器里。
    ///
    /// 只有 fp-outside（x86）置真：那里的 ABI 保存区在帧外，省略未用槽后由序言
    /// 补足 `callee_saved_bytes - saved_registers.bytes()` 的差额；fp-inside 的
    /// 保存区在帧内，仍按约定整张表布局。
    pub is_leaf: bool,

    /// scratch 寄存器池（spill reload 时借用）
    pub scratch_regs: Arc<Vec<PReg>>,
    /// 指令开始前已装入、后续仍需读取的固定物理值；溢出暂存也必须避开。
    /// 与 clobber 不同，这些寄存器此刻保存有效值，不能当作空闲 scratch。
    pub protected_regs: HashMap<usize, Vec<PReg>>,

    /// 函数参数 XReg（live range 需从程序点 0 开始）
    pub param_xregs: Vec<XReg>,
    /// 前 `param_reg_count` 个参数在函数入口分配物理寄存器（ABI 寄存器
    /// 传参）；其余参数（栈参数，Windows x64 第 5+）不预分配寄存器——
    /// 强制 spill 到栈槽，避免参数占满寄存器导致函数体无寄存器可驱逐
    ///（grow_impl_runtime 7 参数 regalloc 失败）。0 = 全部按普通值处理。
    pub param_reg_count: usize,

    /// **入口实参寄存器**（约定给的物理寄存器号，按 ABI 布局顺序）。
    ///
    /// 用途：形参的 home **不能**落在这些号上（预分配阶段回避）。原因：被调方
    /// 收参是一串 `mov home, abi_src`，若某个 home 恰好是**后面**某个形参的
    /// `abi_src`，先收的那条 mov 就把后收的源踩掉了——生成器在**运行期**才知道
    /// home（`__rm.preg`），无法在生成期排出安全顺序。把"入口实参寄存器"当作
    /// 分配约束（标准做法：入口 live-in 寄存器先占住）就把这件事从生成期挪到
    /// 分配期，从根上消掉顺序依赖（2026-11-01）。
    ///
    /// 空 = 不知道/不需要（无调用布局的谱、只做编码试点的夹具）。
    ///
    /// **必须带类**（2026-11-01 修）：GPR 与 FPR 的编号空间各自独立（`r3` 与 `xmm3`
    /// 是两个不同的物理寄存器）。若只存编号，整数入口源（RCX=1、RDX=2）会把
    /// `xmm1`/`xmm2` 一起拉黑 —— 浮点形参被迫落到**调用点会破坏**的 XMM 上
    /// （实测 `float_param_live_across_call`：期望 10、得到 9）。用 [`PReg`] 表达
    /// "号 + 类"这一对事实，比裸 `(u32, RegClass)` 元组更难用错。
    pub entry_arg_srcs: Vec<PReg>,

    /// 与 `param_xregs` 按位对齐的直接寄存器入参源（`None` 表示间接/栈/隐藏参数）。
    /// 叶子函数中若第 `i` 个形参在活跃期内无 clobber 冲突，可直接留在自身的 `param_entry_srcs[i]`
    /// 中实现零入口拷贝，同时仍对所有其他参数屏蔽整张 `entry_arg_srcs`。
    pub param_entry_srcs: Vec<Option<PReg>>,

    /// 按 `(类, 排序后的 callee-saved 集合)` 缓存的候选顺序（跨函数共享）。
    /// 顺序只取决于机器类表、保留寄存器与本约定的 callee-saved。
    pub ranked_candidates: Arc<RankedCandidateCache>,
    /// O0 极速快分配开关（true 走 FastAlloc 单趟路径，false 走 Ion 全局预分析与合并着色）。
    pub fast_mode: bool,
}

/// 候选顺序缓存：键含约定相关的 callee-saved 集合与叶子偏好（同一张机器表在
/// 两种偏好下顺序不同，不能共用）。
pub type RankedCandidateCache =
    std::sync::Mutex<HashMap<(RegClass, bool, Vec<(RegClass, u32)>), Arc<Vec<PReg>>>>;

/// 单个寄存器类的配置。
#[derive(Clone, Debug)]
pub struct ClassConfig {
    /// 此类可分配的物理寄存器编号列表
    pub allocatable: Vec<u32>,
    /// 后端帧搬运声明的容量和对齐；None 不能被宽度默认值替代。
    pub spill: Option<SpillLayout>,
}

/// 与函数无关的分配器静态配置：类表、拓扑、scratch、SP/FP 视图。
///
/// `spill_layout`/`register_classes`/`register_topology` 都是**机器**事实，但生成器
/// 每次调用都会重建；逐函数重建会让小函数的 regalloc 被配置构造淹没。本类型由
/// `CompileContext` 缓存、`MachineCompiler` 跨函数共享；共享的是 `Arc`，逐函数只
/// 克隆指针，不做 HashMap/Vec 深拷贝。ABI 相关的 `callee_saved`/形参个数仍按请求计算。
#[derive(Clone, Debug)]
pub struct RegAllocMachineStatic {
    pub topology: Arc<RegTopology>,
    pub classes: Arc<HashMap<RegClass, ClassConfig>>,
    pub sp_reg: Option<PReg>,
    pub fp_reg: Option<PReg>,
    pub scratch_regs: Arc<Vec<PReg>>,
    /// 候选顺序缓存（机器固定；键另含约定的 callee-saved 集合）。
    pub ranked_candidates: Arc<RankedCandidateCache>,
}

impl RegAllocMachineStatic {
    pub(crate) fn build<M: crate::machine::target::TargetMachine>(
        machine: &M,
    ) -> Result<Self, IrError> {
        let ri = machine.reg_info();
        let frame = machine.frame_lowering();
        let reg_class_infos = ri.register_classes();
        let mut classes = HashMap::new();
        for info in &reg_class_infos {
            classes.insert(
                info.reg_class,
                ClassConfig {
                    allocatable: info.allocatable.clone(),
                    spill: frame.spill_layout(info.reg_class)?,
                },
            );
        }
        let mut topology = ri.register_topology();
        // 消费 `[reg.<name>].pair_of` 声明：将配对寄存器与其两个相邻成员子寄存器加入物理冲突边。
        for pair_info in &reg_class_infos {
            if let Some(member_name) = pair_info.pair_of
                && let Some(member_info) = reg_class_infos.iter().find(|c| c.name == member_name)
            {
                for &pair_idx in &pair_info.allocatable {
                    let lo_idx = pair_idx.saturating_mul(2);
                    let hi_idx = lo_idx.saturating_add(1);
                    let pair_preg = PReg::new(pair_idx, pair_info.reg_class);
                    let lo_preg = PReg::new(lo_idx, member_info.reg_class);
                    let hi_preg = PReg::new(hi_idx, member_info.reg_class);
                    topology.add_pair_conflict(pair_preg, lo_preg, hi_preg);
                }
            }
        }
        Ok(Self {
            topology: Arc::new(topology),
            classes: Arc::new(classes),
            sp_reg: match ri.sp_reg() {
                FrameAccess::Register(r) => Some(PReg::new(r.to_index(), r.class())),
                FrameAccess::StackOffset(_) | FrameAccess::None => None,
            },
            fp_reg: ri.fp_reg().map(|r| PReg::new(r.to_index(), r.class())),
            scratch_regs: Arc::new(ri.scratch_regs()),
            ranked_candidates: Arc::new(std::sync::Mutex::new(HashMap::new())),
        })
    }
}

impl RegAllocConfig {
    /// 从原始参数构造最小配置（用于测试）。
    #[cfg(test)]
    pub fn new(num_gp_regs: u32, num_fp_regs: u32, sp_reg: u32, fp_reg: Option<u32>) -> Self {
        let mut classes = HashMap::new();
        classes.insert(
            RegClass::GPR64,
            ClassConfig {
                allocatable: (0..num_gp_regs).collect(),
                spill: Some(SpillLayout { size: 8, align: 8 }),
            },
        );
        classes.insert(
            RegClass::FPR64,
            ClassConfig {
                allocatable: (0..num_fp_regs).collect(),
                spill: Some(SpillLayout { size: 8, align: 8 }),
            },
        );
        Self {
            topology: Arc::new(test_topology()),
            diagnostics: Default::default(),
            classes: Arc::new(classes),
            sp_reg: Some(PReg::new(sp_reg, RegClass::GPR64)),
            fp_reg: fp_reg.map(|num| PReg::new(num, RegClass::GPR64)),
            callee_saved: Vec::new(),
            is_leaf: false,
            // 空池：真正的后端由 TargetRegInfo::scratch_regs() 填（这里有值就是写死类，
            // 会撞「宿主生产代码不得出现写死寄存器类」守卫）。测试若要走溢出编辑，在测试
            // 模块里自己塞一个（见 egalloc_bt.rs 的 make_config）。
            scratch_regs: Arc::new(Vec::new()),
            protected_regs: HashMap::new(),
            param_xregs: Vec::new(),
            param_reg_count: 0,
            entry_arg_srcs: Vec::new(),
            param_entry_srcs: Vec::new(),
            ranked_candidates: Arc::new(std::sync::Mutex::new(HashMap::new())),
            fast_mode: false,
        }
    }
}

/// 合成测试机器显式声明三个资源文件及其宽度；生产后端没有类别回退。
#[cfg(test)]
pub(crate) fn test_topology() -> RegTopology {
    let mut views = Vec::new();
    for slot in 0..64 {
        for bits in [1, 4, 8, 16, 32, 64, 128, 256, 512] {
            for (file, class) in [
                (0, RegClass::GPR(bits)),
                (1, RegClass::FPR(bits)),
                (1, RegClass::VEC(bits)),
                (2, RegClass::KReg(bits)),
            ] {
                views.push((
                    PReg::new(slot, class),
                    RegStorage::new(
                        RegRegion::new(file * 64 + slot, 0, u32::from(bits)),
                        RegRegion::new(file * 64 + slot, 0, 512),
                    ),
                ));
            }
        }
    }
    RegTopology::new(views).unwrap()
}

// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_new_defaults() {
        let cfg = RegAllocConfig::new(16, 16, 13, Some(14));
        assert_eq!(cfg.sp_reg, Some(PReg::new(13, RegClass::GPR64)));
        assert_eq!(cfg.fp_reg, Some(PReg::new(14, RegClass::GPR64)));
        assert_eq!(cfg.classes.len(), 2);
        assert!(cfg.callee_saved.is_empty());
        assert!(cfg.param_xregs.is_empty());
    }

    #[test]
    fn test_config_gpr_class() {
        let cfg = RegAllocConfig::new(8, 0, 7, None);
        let gpr = cfg.classes.get(&RegClass::GPR64).unwrap();
        assert_eq!(gpr.allocatable.len(), 8);
        assert_eq!(gpr.spill, Some(SpillLayout { size: 8, align: 8 }));
    }

    #[test]
    fn test_config_fpr_class() {
        let cfg = RegAllocConfig::new(0, 16, 7, None);
        let fpr = cfg.classes.get(&RegClass::FPR64).unwrap();
        assert_eq!(fpr.allocatable.len(), 16);
        assert_eq!(fpr.spill, Some(SpillLayout { size: 8, align: 8 }));
    }
}
