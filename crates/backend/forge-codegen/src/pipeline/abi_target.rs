//! **宿主 `AbiTarget` 适配器**（v20 A3）：把真实后端的 `TargetRegInfo`/`TargetMachine`
//! 喂给 `forge-abi` 的引擎，于是"IR 签名 + 约定数据"能算出真机 `AbiPlan`。
//!
//! ```text
//! Function ──sig_view──► forge_abi::Signature
//!                              │
//! M: TargetMachine ──本模块──► AbiTarget（寄存器文件 + 能力申报）
//!                              ▼
//!                        AbiRegistry::plan() → AbiPlan
//! ```
//!
//! ABI 下标取后端声明的具名视图目录；编码号和类直接读取条目，不能从下标推算。
//! CLI 与 DSL 生成器共用该目录投影；掩码、宽视图及稀疏编号无需在核心追加分支。
//!
//! 入口、调用点及合法化使用同一请求的机器与 ABI 数据，均由本适配层调用引擎。
//! 调用点的闭包拥有 Arc，不读取全局目录或保留进程生命周期的机器。

use forge_abi::{AbiError, AbiPlan, AbiRegistry, AbiTarget, Signature};
use forge_ir::RegClass;
use forge_ir::ir::function::Function;
use forge_isa_runtime::machine::call_layout::{VaInfo, VaInit, VaInitVal};
use forge_isa_runtime::machine::call_plan::{CallPlanError, CallRequest};
use forge_isa_runtime::machine::target::TargetMachine;

/// `TargetMachine` 上的 `AbiTarget` 视图。
pub struct MachineAbiTarget<'a, M: TargetMachine> {
    machine: &'a M,
    views: Vec<forge_isa_runtime::machine::reg_info::RegisterView>,
    topology: forge_ir::RegTopology,
    pointer: forge_abi::TyView,
}

impl<'a, M: TargetMachine> MachineAbiTarget<'a, M> {
    pub fn new(machine: &'a M, pointer: forge_abi::TyView) -> Self {
        Self {
            machine,
            views: machine.reg_info().register_views(),
            topology: machine.reg_info().register_topology(),
            pointer,
        }
    }

    fn physical_index(&self, physical: forge_ir::PReg) -> Option<u32> {
        self.views
            .iter()
            .position(|v| v.physical == physical)
            .map(|i| i as u32)
    }
}

impl<M: TargetMachine> AbiTarget for MachineAbiTarget<'_, M> {
    fn register_topology(&self) -> forge_ir::RegTopology {
        self.topology.clone()
    }
    fn pointer_layout(&self) -> forge_abi::TyView {
        self.pointer.clone()
    }
    fn isa_name(&self) -> &str {
        self.machine.isa_info().name()
    }
    fn reg_count(&self) -> u32 {
        self.views.len() as u32
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        self.views.get(index as usize).map(|v| v.name.into())
    }
    fn reg_class(&self, index: u32) -> RegClass {
        self.views[index as usize].physical.class
    }
    fn reg_slot(&self, index: u32) -> u32 {
        self.views[index as usize].physical.num
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        self.views
            .iter()
            .position(|v| v.name == name || v.aliases.contains(&name))
            .map(|i| i as u32)
    }
    fn pinned(&self, index: u32) -> bool {
        self.views.get(index as usize).is_none_or(|v| v.pinned)
    }
    fn allocatable(&self) -> Vec<u32> {
        self.views
            .iter()
            .enumerate()
            .filter(|(_, v)| v.allocatable)
            .map(|(i, _)| i as u32)
            .collect()
    }
    fn spill_scratch(&self) -> Vec<u32> {
        self.machine
            .reg_info()
            .scratch_regs()
            .into_iter()
            .filter_map(|r| self.physical_index(r))
            .collect()
    }
    fn allocatable_views(&self) -> Vec<forge_ir::PReg> {
        // 值类可以没有独立编码名（例如窄值借用宽寄存器）；破坏集仍取完整分配类表。
        self.machine
            .reg_info()
            .register_classes()
            .into_iter()
            .flat_map(|info| {
                info.allocatable
                    .into_iter()
                    .map(move |slot| forge_ir::PReg::new(slot, info.reg_class))
            })
            .collect()
    }
    fn link_reg(&self) -> Option<u32> {
        self.machine
            .reg_info()
            .link_register()
            .and_then(|r| self.physical_index(r))
    }
}

/// 把一个 IR 函数的签名算成 `AbiPlan`（宿主侧唯一入口）。
pub fn plan_for_function<M: TargetMachine>(
    machine: &M,
    registry: &AbiRegistry,
    conv: &str,
    func: &Function,
) -> Result<AbiPlan, AbiError> {
    let pointer = forge_abi::TyView::from_ir_type(&func.types.borrow(), forge_ir::TypeId::PTR);
    let target = MachineAbiTarget::new(machine, pointer);
    let sig =
        crate::pipeline::sig_view::signature_view(func).map_err(|e| AbiError::Unsupported {
            conv: conv.to_string(),
            what: format!("IR 签名投影失败：{e}"),
        })?;
    registry.plan(&target, conv, &sig)
}

/// 同 [`plan_for_function`]，但签名由调用方直接给（调用点/外部声明的场景）。
pub fn plan_for_signature<M: TargetMachine>(
    machine: &M,
    registry: &AbiRegistry,
    conv: &str,
    sig: &Signature,
    pointer: forge_abi::TyView,
) -> Result<AbiPlan, AbiError> {
    let target = MachineAbiTarget::new(machine, pointer);
    registry.plan(&target, conv, sig)
}

/// **按 [`CallRequest`]（形状面）算被调方的 plan**（v20 A5-3）：调用点只有形状，没有被调方的
/// `Function`，而落点必须由引擎给——这条入口就是那一步。名字只用于诊断（`a0`/`a1`…）。
///
/// 请求里带三件东西：`args`（实参形状）、`rets`（**全部**返回形状，多个 = 多值返回）、
/// `variadic`（被调方是不是变参、命名几个——调用点自己判不出"未命名实参在只走栈的约定里
/// 要改判到栈"，由宿主查模块签名表给出）。
///
/// 形状就是引擎的 [`TyView`](forge_abi::TyView)：**不再有"运行时形状 → 引擎视图"的桥**
/// （v23 M2——那份桥曾是第二份投影，退化策略与被调方一侧不一致会让 HFA 两边分叉）。
pub fn plan_for_shapes<M: TargetMachine>(
    machine: &M,
    registry: &AbiRegistry,
    req: &CallRequest,
) -> Result<AbiPlan, AbiError> {
    let params: Vec<(String, forge_abi::TyView)> = req
        .args
        .iter()
        .enumerate()
        .map(|(i, s)| (format!("a{i}"), s.clone()))
        .collect();
    let mut sig = Signature::with_rets(params, req.rets.clone()).with_attrs(req.attrs.clone());
    // 被调方是变参 ⇒ 告诉引擎"前 `fixed` 个是命名的"，其余走 `variadic_stack_only` 的规则。
    if let Some((true, fixed)) = req.variadic {
        sig = sig.variadic(fixed as usize);
    }
    // 宿主操作系统不参与目标 ABI；位置计数和命名参数边界均由引擎决定。
    plan_for_signature(machine, registry, &req.conv, &sig, req.pointer.clone())
}

/// 请求拥有的调用点规划器。机器及规则随 Arc 保活，释放最后一个请求后即可释放，
/// 不泄漏机器，也不在调用点重新获取可能已被修改的全局规则。
pub fn call_planner<M: TargetMachine>(
    machine: std::sync::Arc<M>,
    registry: std::sync::Arc<AbiRegistry>,
) -> std::sync::Arc<dyn forge_isa_runtime::machine::call_plan::CallPlanner> {
    std::sync::Arc::new(move |req: &CallRequest| {
        plan_for_shapes(machine.as_ref(), &registry, req).map_err(|e| CallPlanError::Failed {
            conv: req.conv.clone(),
            why: e.to_string(),
        })
    })
}

/// `AbiPlan` → **宿主侧的变参外壳**（v23 M2）。
///
/// 发射端现在**直接读 `AbiPlan`**（plan 就是运行时与生成物共用的那份数据），这里只补
/// `va_list` 字段初值由引擎记录的命名参数边界转换得到，不重新推导参数分配。
pub fn va_info(plan: &AbiPlan) -> Option<VaInfo> {
    let area = plan.va_area.as_ref()?;
    Some(VaInfo {
        shape: area.shape.clone(),
        size: area.size,
        align: area.align,
        stack_only: area.stack_only,
        save_contiguous: area.save_contiguous,
        fields: area.fields.clone(),
        save: area.save.clone(),
        init: va_init(plan, area),
        arg_rules: area.arg_rules.clone(),
    })
}

/// **`va_list` 对象的初值**（v20 变参 V3/V6）：宿主按本函数的 plan + **取参规则**
/// （`arg_rules`）逐字段算好——生成物是各约定通用的，算不出"已用掉几个参数寄存器 /
/// 溢出区从哪开始"。
///
/// **不给任何约定开分支**：每个字段的值由它在规则里的**角色**决定——
///
/// - **游标**（`int.cursor`/`float.cursor`）：计数式为区域起点加已用字节；
///   顶端相对式为剩余字节的负值；地址式为首个可用保存槽或命名栈参数末尾；
/// - **基址**（`base`）：保存区基址 + （往下数式 ⇒ 本类区域字节数；否则 0）；
/// - **溢出区**（`overflow`）：未命名实参区地址；
/// - 其余字段（该约定没用到）：写 0。
///
/// 未命名栈实参起点 = `first_arg_offset + area.start.stack_bytes`（相对被调方帧基址）。
/// 参数区包含 shadow、按值对象、间接指针及对齐填充；副本临时区不属于参数区。
pub fn va_init(plan: &AbiPlan, area: &forge_abi::plan::VaArea) -> Option<VaInit> {
    let unnamed_off = i64::from(plan.stack.first_arg_offset) + i64::from(area.start.stack_bytes);
    // 保存区里**整数类的字节数**（= 浮点区起点）：槽表由引擎按"整数池在前"排，
    // 所以前导同类槽的长度就是它（不写死槽数/槽宽）。
    let int_region_end: u32 = area
        .save
        .as_ref()
        .map(|s| {
            s.slots
                .iter()
                .take_while(|sl| !sl.reg.class.is_fp())
                .map(|sl| sl.size)
                .sum()
        })
        .unwrap_or(0);
    let save_end = area.save.as_ref().map(|s| s.size).unwrap_or(0);
    let r = &area.arg_rules;
    // 保存槽宽来自目标约定，与宿主 usize、目标指针宽及物理寄存器宽分别独立。
    // 已耗尽的池钳制到区域末尾；共享位置可能大于某个池的容量。
    let cursor_init = |rule: &forge_abi::plan::VaArgRule, used: u32, bytes: u32| -> i64 {
        let span = (u64::from(rule.step) * u64::from(used)).min(u64::from(bytes));
        if rule.cursor_counts_down {
            span as i64 - i64::from(bytes)
        } else {
            i64::from(rule.cursor_origin) + span as i64
        }
    };
    let linear_init = || {
        let used = u64::from(area.start.int_slots) * u64::from(r.int.step);
        let home = area.save.as_ref().and_then(|s| s.frame_offset);
        if let Some(home) = home.filter(|_| used < u64::from(int_region_end)) {
            VaInitVal::FrameOff(i64::from(home) + used as i64)
        } else if area.save_contiguous && used < u64::from(int_region_end) {
            VaInitVal::SaveOff(used as u32)
        } else {
            // 保存区耗尽后必须越过命名栈参数；SaveOff(save.size) 只到入口 SP。
            VaInitVal::FrameOff(unnamed_off)
        }
    };
    let mut fields = Vec::with_capacity(area.fields.len());
    for i in 0..area.fields.len() {
        let is_int_cursor = i == r.int.cursor;
        let is_fp_cursor = i == r.float.cursor;
        let val = if is_int_cursor {
            if r.int.base.is_some() {
                VaInitVal::Imm(cursor_init(&r.int, area.start.int_slots, int_region_end) as u64)
            } else {
                linear_init()
            }
        } else if is_fp_cursor {
            if r.float.base.is_some() {
                VaInitVal::Imm(cursor_init(
                    &r.float,
                    area.start.float_slots,
                    save_end - int_region_end,
                ) as u64)
            } else {
                linear_init()
            }
        } else if Some(i) == r.int.base {
            VaInitVal::SaveOff(if r.int.cursor_counts_down {
                int_region_end
            } else {
                0
            })
        } else if Some(i) == r.float.base {
            VaInitVal::SaveOff(if r.float.cursor_counts_down {
                save_end
            } else {
                0
            })
        } else if Some(i) == r.int.overflow || Some(i) == r.float.overflow {
            VaInitVal::FrameOff(unnamed_off)
        } else {
            VaInitVal::Imm(0)
        };
        fields.push(val);
    }
    Some(VaInit { fields })
}
