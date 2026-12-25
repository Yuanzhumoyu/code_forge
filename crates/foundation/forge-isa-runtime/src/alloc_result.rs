//! AllocResult — 寄存器分配的完整输出。
//!
//! 替代旧 `AllocResult`，作为分配器与管线后续阶段之间的接口。
//! VCode 在分配后不变，所有分配信息在此 struct 中。

use forge_ir::*;

/// **一次溢出编辑**（v23 M5 的 `SpillEdit`）：分配器对"这条指令前后要把值搬进/搬出栈"
/// 给出的**显式决定**，发射侧退化为"按序执行编辑"。
///
/// 为什么要有它：编辑以前是**发射期临时算出来的**（`emit_inst_with_spills` 里现查
/// `spill_slots`/`assignments`、现挑 scratch、现判 `settable`）——决策与执行混在一处，
/// 分配器真正的逐点状态（哪个值此刻在栈上）反而用不上（发射侧只能看**最终**表）。
/// 决策回到分配器之后：① 发射侧只剩"装值 / 改写字段 / 写回槽"三种动作；
/// ② 驱逐策略想升级为"驱逐活跃值"时，只要多产出一条 `Store` 即可（现状只驱逐死值）。
///
/// 顺序约定：同一条指令的编辑里，`Reload` 在前、`Bind` 居中、`Store` 在后——
/// 发射侧据此分三段执行（装值 → 改写字段 → 发指令 → 写回）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpillEdit {
    /// 指令**前**把槽里的值装进 scratch（宽度档由 `width` 选，指令族由 `class` 选）。
    Reload {
        slot: SpillSlot,
        scratch: PReg,
        class: RegClass,
        width: u16,
    },
    /// 把指令的某个寄存器字段改写成 scratch（该字段此前指向被溢出的 vreg）。
    Bind {
        field: u8,
        scratch: PReg,
        class: RegClass,
    },
    /// 指令**后**把 scratch 的值写回槽（spilled def）。
    Store {
        slot: SpillSlot,
        scratch: PReg,
        class: RegClass,
        width: u16,
    },
}

/// 寄存器分配的完整输出。
///
/// 管线后续阶段（encoder, frame lowering, spill emit）只读取此结构，
/// 不修改 VCode。这是唯一的分配结果类型；旧的 `AllocResult` 已在 v20 删除。
#[derive(Clone, Debug)]
pub struct AllocResult {
    /// **密集**的 XReg → PReg 分配映射（下标 = `XReg::index()`；`None` = 未分配到寄存器）。
    ///
    /// v23 M5（输出密集化）：原来是 `HashMap<XReg, PReg>`，而发射/序言**每条指令每个
    /// 操作数**都要查一次（热路径）；改成按下标直取的 `Vec` 后查询退化为一次边界检查。
    /// 语义不变——读侧一律走 [`AllocResult::preg`]/[`AllocResult::has_preg`]。
    pub assignments: Vec<Option<PReg>>,
    /// **本次调用的中性布局**（v20 A3b-2b）：由管线从 `AbiPlan` 转好塞进来。
    ///
    /// 序言/尾声（`TargetFrameLowering::emit_prologue/epilogue`）只拿到本结构体、
    /// 拿不到 `LowerCtx`，所以"保存谁 / 栈区多大 / 参数落在哪"必须挂在这里才能读到。
    /// 活跃入口参数缺少计划时必须报错，不能恢复按寄存器名字猜测的路径。
    pub call_layout: Option<forge_abi_model::AbiPlan>,
    /// **密集**的 XReg → 溢出槽映射（下标 = `XReg::index()`；`None` = 没溢出）。
    /// 同 `assignments`：热路径查询，走 [`AllocResult::spill_slot`]/[`AllocResult::is_spilled`]。
    pub spill_slots: Vec<Option<SpillSlot>>,
    /// **寄存器压力峰值**：分配过程中"同时占用物理寄存器"的值数上限（v27 M6-91，P4）。
    ///
    /// 判读：接近/超过可分配寄存器数 ⇒ 必然有值被溢出（配合 `SPILL-VALUE`/`SPILL-EDIT`
    /// 事件定位"是谁、搬到哪"）。它是**观测值**，不参与分配决策。
    pub peak_live: usize,
    /// **逐指令的溢出编辑序列**（下标 = 指令在 vcode 里的全局序号；空 = 该指令不需要
    /// 任何溢出搬运）。由分配器产出、发射侧按序执行——见 [`SpillEdit`]。
    pub edits: Vec<Vec<SpillEdit>>,
    /// 函数参数 XReg 列表（用于 prologue 中从 ABI 寄存器复制参数）。
    ///
    /// 虚拟类描述分配池；实际参数对象大小来自 param_bytes，源位置来自 call_layout。
    /// 类别和宽度阈值不能推导按值／间接传参方式。
    pub param_vregs: Vec<XReg>,
    /// 栈参数区字节数（shadow space + 第 5+ 参数槽，见 LowerCtx.
    /// max_stack_arg_bytes）。不含 spill 区起点的对齐填充；搬运坐标读取 frame_info。
    pub stack_arg_bytes: u32,
    /// **rbp 之下**、spill 基点用的字节数（v27 M6-95，与 `frame_layout_info` 同源）。
    ///
    /// fp-outside（x86） = callee-saved push 的字节数（**不含帧指针保存槽**：它在
    /// `[rbp]`，不在 rbp 之下）；fp-inside（arm64/riscv） = 0（保存区在帧内顶部）。
    /// `move_args` 收 spilled 参数与 emission 的 spill 编辑**必须**用同一个值，否则
    /// 同一槽被两处按不同基点寻址（实测：槽 0 落在 `rsp - 8` = `call` 压返回地址处）。
    pub callee_saved_bytes: i64,
    /// **寄存器保存区**在帧内的偏移（相对帧基址；`None` = 本函数没有，v20 变参 V3）。
    /// 序言按 `call_layout.va.save` 的槽表把参数寄存器存到 `[帧基址 + 本偏移 + 槽偏移]`。
    pub va_save_off: Option<i64>,
    /// 每个参数的 **IR 类型字节数**（与 param_vregs 对齐）——由 `CompileState`
    /// 在分配后按值描述填充。直接收参保留这些字节，间接收参要求精确读取，不能以
    /// 指针宽度、载体容量或固定向量档位代替。0 = 未知，活跃收参必须拒绝；
    /// 从更宽对象读取会越界，从更窄对象读取会丢失高位。IR 类型不在 vreg 里，
    /// 因而不能仅从 vreg 还原这一事实。
    pub param_bytes: Vec<u16>,
    /// ABI 保存义务的完整槽布局；管线在分配前生成，序言与尾声只消费坐标。
    pub saved_registers: crate::machine::saved_registers::SavedRegisters,
    /// 序言固定保存区；坐标相对入口 SP，不能和建立 FP 后的 ABI 槽混用。
    pub fixed_saved_registers: crate::machine::saved_registers::SavedRegisters,
    /// 纯叶子无帧快路径标记：为 `true` 时序言跳过栈探测/保存区/帧指针建立与栈分配，
    /// 尾声仅发射返回指令。由管线在确认零调用、零保存寄存器、零局部槽、零 spill 与零栈参后置位。
    pub omit_frame: bool,
    /// 帧布局信息
    pub frame_info: FrameInfo,
}

/// 栈帧上的溢出槽。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpillSlot {
    /// 相对 spill 区最低地址的非负字节偏移；不是相对 FP 或 SP 的最终地址。
    pub offset: i32,
    /// 后端搬运要求的槽容量（字节），可以大于值宽，也可以超过 255 字节。
    pub size: u32,
}

/// 分配器给出区域大小和对齐；整帧布局补充区域相对最终 SP 的起点。
#[derive(Clone, Copy, Debug)]
pub struct FrameInfo {
    /// 溢出区域已用字节数，含槽间填充；尾部不额外向某个架构的对齐值取整。
    pub spill_area_size: u32,
    /// 所有实际槽的对齐要求的最小公倍数；空区为 1。
    pub spill_area_align: u32,
    /// spill 区最低地址距最终 SP 的字节数，由整帧布局在 outgoing 区之后对齐。
    pub spill_base_offset: u32,
    /// 单条指令最多需要的同时 scratch 寄存器数
    /// 用于 frame lowering 验证 scratch 池足够
    pub max_concurrent_spills: usize,
}

impl FrameInfo {
    /// 序言收参与逐指令 spill 共用坐标转换。最终 SP 就在 spill 区下方，
    /// 只有 FP 口径需要扣除帧大小及外置保存区；SP 口径不能再次扣除 push 字节。
    pub fn spill_address(
        &self,
        slot_offset: i32,
        frame_size: u32,
        external_saves: i64,
    ) -> Result<crate::machine::frame::FrameAddress, IrError> {
        self.spill_address_with_growth(
            slot_offset,
            frame_size,
            external_saves,
            crate::machine::frame::StackGrowth::Down,
        )
    }

    /// 按目标栈增长方向计算 spill 槽的 SP/FP 坐标：
    /// - `Down`：最终 SP 在帧底，spill 位于 `SP + spill_base + slot` / `FP - frame_size - external_saves + sp_off`；
    /// - `Up`：最终 SP 在帧顶，spill 位于 `SP - (spill_base + slot)` / `FP + frame_size + external_saves - sp_off`。
    pub fn spill_address_with_growth(
        &self,
        slot_offset: i32,
        frame_size: u32,
        external_saves: i64,
        growth: crate::machine::frame::StackGrowth,
    ) -> Result<crate::machine::frame::FrameAddress, IrError> {
        if slot_offset < 0 || external_saves < 0 {
            return Err(IrError::Semantic("invalid spill coordinate".into()));
        }
        let rel = i64::from(self.spill_base_offset) + i64::from(slot_offset);
        let (sp_raw, fp_raw) = match growth {
            crate::machine::frame::StackGrowth::Down => {
                let fp = (rel - i64::from(frame_size)).checked_sub(external_saves);
                (Some(rel), fp)
            }
            crate::machine::frame::StackGrowth::Up => {
                let sp = rel.checked_neg();
                let fp = i64::from(frame_size)
                    .checked_add(external_saves)
                    .and_then(|total| total.checked_sub(rel));
                (sp, fp)
            }
        };
        let fp_offset = fp_raw
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| IrError::Semantic("spill coordinate exceeds frame range".into()))?;
        let sp_offset = sp_raw
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| IrError::Semantic("spill coordinate exceeds frame range".into()))?;
        Ok(crate::machine::frame::FrameAddress {
            sp: Some(i64::from(sp_offset)),
            fp: Some(i64::from(fp_offset)),
        })
    }
}

impl Default for AllocResult {
    fn default() -> Self {
        Self {
            call_layout: None,
            assignments: Vec::new(),
            spill_slots: Vec::new(),
            peak_live: 0,
            edits: Vec::new(),
            param_vregs: Vec::new(),
            stack_arg_bytes: 0,
            callee_saved_bytes: 0,
            va_save_off: None,
            param_bytes: Vec::new(),
            saved_registers: Default::default(),
            fixed_saved_registers: Default::default(),
            omit_frame: false,
            frame_info: FrameInfo {
                spill_area_size: 0,
                spill_area_align: 1,
                spill_base_offset: 0,
                max_concurrent_spills: 0,
            },
        }
    }
}

impl AllocResult {
    // ── 查询方法 ──

    /// 查询 XReg 分配的物理寄存器。
    #[inline]
    pub fn preg(&self, vreg: XReg) -> Option<PReg> {
        self.assignments
            .get(vreg.index() as usize)
            .copied()
            .flatten()
    }

    /// XReg 是否**分配到了**寄存器（`preg` 的布尔形式；生成的序言用它替代
    /// `assignments.contains_key(&pv)`）。
    #[inline]
    pub fn has_preg(&self, vreg: XReg) -> bool {
        self.preg(vreg).is_some()
    }

    /// XReg 是否被溢出到栈上。
    #[inline]
    pub fn is_spilled(&self, vreg: XReg) -> bool {
        self.spill_slots
            .get(vreg.index() as usize)
            .is_some_and(|s| s.is_some())
    }

    /// 获取 XReg 的溢出槽信息。
    #[inline]
    pub fn spill_slot(&self, vreg: XReg) -> SpillSlot {
        self.spill_slots
            .get(vreg.index() as usize)
            .copied()
            .flatten()
            .unwrap_or_else(|| {
                panic!(
                    "vreg {} 没有溢出槽——调用方必须先判 is_spilled（v23 M5 密集表：\
                     越界与空槽都是编程错误）",
                    vreg.index()
                )
            })
    }
    // ── 构造方法 ──

    // ── 核心 API ──

    /// 创建空 AllocResult。
    pub fn new() -> Self {
        Self::default()
    }

    /// 解析 XReg → PReg，已溢出/未分配时返回 IrError。
    /// 这是 DSL 生成的 emit_inst 代码使用的核心 API。
    pub fn resolve(&self, vreg: XReg) -> Result<PReg, IrError> {
        self.preg(vreg).ok_or_else(|| {
            if self.is_spilled(vreg) {
                IrError::RegAlloc(format!(
                    "vreg {} is spilled to stack (offset {}), not in a register",
                    vreg,
                    self.spill_slot(vreg).offset
                ))
            } else {
                IrError::RegAlloc(format!("unallocated vreg {}", vreg))
            }
        })
    }

    /// 插入 VReg → PReg 映射（密集表按需长大）。
    pub fn insert(&mut self, vreg: XReg, preg: PReg) {
        let i = vreg.index() as usize;
        grow_to(&mut self.assignments, i);
        grow_to(&mut self.spill_slots, i);
        self.assignments[i] = Some(preg);
    }

    /// 插入 VReg → 溢出槽（同样把**两张**表一起长大到同长：长度不一致会让越界查询
    /// 把"没有该状态"误读成另一种状态）。
    pub fn insert_spill(&mut self, vreg: XReg, slot: SpillSlot) {
        let i = vreg.index() as usize;
        grow_to(&mut self.assignments, i);
        grow_to(&mut self.spill_slots, i);
        self.spill_slots[i] = Some(slot);
    }
}

/// 把密集表长大到至少能放下下标 `i`（`None` = 该 vreg 没有对应状态）。
fn grow_to<T: Clone>(v: &mut Vec<Option<T>>, i: usize) {
    if v.len() <= i {
        v.resize(i + 1, None);
    }
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_preg(idx: u32, class: RegClass) -> PReg {
        PReg::new(idx, class)
    }

    /// 构造第 n 号 GPR 临时寄存器（测试辅助：经 XRegAllocator 受控创建）。
    fn xgpr(n: u32) -> XReg {
        XReg::new(n, RegClass::GPR64)
    }

    /// 构造第 n 号 FPR 临时寄存器。
    fn xfpr(n: u32) -> XReg {
        let mut xa = XRegAllocator::new();
        for _ in 0..n {
            xa.alloc_default(RegClass::FPR64);
        }
        xa.alloc_default(RegClass::FPR64)
    }

    #[test]
    fn test_is_spilled_and_spill_slot() {
        let mut result = AllocResult::new();
        let v = xgpr(5);
        assert!(!result.is_spilled(v));

        result.insert_spill(
            v,
            SpillSlot {
                offset: -16,
                size: 8,
            },
        );
        assert!(result.is_spilled(v));
        assert_eq!(result.spill_slot(v).offset, -16);
        assert_eq!(result.spill_slot(v).size, 8);
    }

    #[test]
    fn test_resolve_success() {
        let mut result = AllocResult::new();
        let p = make_preg(5, RegClass::FPR64);
        result.insert(xfpr(3), p);
        assert_eq!(result.resolve(xfpr(3)).unwrap(), p);
    }

    #[test]
    fn test_resolve_spilled_error() {
        let mut result = AllocResult::new();
        result.insert_spill(
            xgpr(4),
            SpillSlot {
                offset: -8,
                size: 4,
            },
        );
        let err = result.resolve(xgpr(4)).unwrap_err();
        assert!(format!("{}", err).contains("spilled"));
    }

    #[test]
    fn test_resolve_unallocated_error() {
        let result = AllocResult::new();
        let err = result.resolve(xgpr(99)).unwrap_err();
        assert!(format!("{}", err).contains("unallocated"));
    }

    #[test]
    fn test_default() {
        let r = AllocResult::default();
        assert!(r.assignments.is_empty());
        assert_eq!(r.frame_info.spill_area_size, 0);
        assert_eq!(r.frame_info.max_concurrent_spills, 0);
    }

    #[test]
    fn spill_coordinates_preserve_the_same_address_with_external_saves() {
        // outgoing 长度不是 spill 对齐的倍数，区域起点包含显式填充。
        // 在不同地址宽度和内／外置保存区下，两种基址必须访问同一字节。
        for pointer_bytes in [1, 2, 4, 8] {
            for external_saves in [0, 3 * pointer_bytes] {
                let frame = FrameInfo {
                    spill_base_offset: 16,
                    ..AllocResult::default().frame_info
                };
                let frame_size = 64;
                let fp = 200i64;
                let sp = fp - external_saves - i64::from(frame_size);
                for slot in [0, 1, 7, 16] {
                    let address = frame
                        .spill_address(slot, frame_size, external_saves)
                        .unwrap();
                    assert_eq!(sp + address.sp.unwrap(), fp + address.fp.unwrap());
                    assert_eq!(address.sp, Some(i64::from(16 + slot)));
                }
            }
        }
        let frame = AllocResult::default().frame_info;
        assert!(frame.spill_address(-1, 0, 0).is_err());
        assert!(frame.spill_address(0, u32::MAX, 0).is_err());
        assert!(frame.spill_address(0, 1, i64::MAX).is_err());
    }
}
