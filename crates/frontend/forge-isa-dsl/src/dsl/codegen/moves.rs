//! **搬运族派生**（v20 V8）：ISA 只写"这条指令搬多少位"（`data_width`），
//! **方向、操作数集合、立即数/内存** 全部由操作数结构（槽 kind/class + 角色
//! `in`/`out`/`inout`）派生——不再有 `gpr_mov`/`fpr_mov`/`vec_mov`/`gpr_mov_imm`/
//! `fpr_to_gpr_mov`/`gpr_to_fpr_mov`/`wide_vec_load`/`wide_vec_store` 这些手写角色。
//!
//! # 为什么这样够
//!
//! 一条搬运指令的四个事实里，**三个已经在操作数结构里**：
//!
//! | 事实 | 来源 |
//! | --- | --- |
//! | 谁进谁出（方向） | 槽角色：`out`/`inout` = 目的，`in` = 来源 |
//! | 接受哪些寄存器 | 槽的 `class`/`classes`/`registers` 与目标物理拓扑 |
//! | 立即数还是寄存器 | 槽的 `kind`（`Imm`/`Reg`/`Mem`） |
//! | **宽度** | **不在结构里——只能写出来** |
//!
//! 最后一行是这张表存在的唯一理由：x86 的 `MOVSS`/`MOVSD` 共用 `fpr16`(xmm) 槽，
//! riscv 的 `FSGNJ_S`/`FSGNJ_D` 共用 `fpr4` 槽——**同一条指令的槽分不出 32/64**，
//! 而 x86 的 `MOV r/m64, r64` 与 `mov eax, ecx` 也共用一条指令（族内宽度随操作数）。
//! 宽度必须是人写的数据（`data_width`），其余全部派生。
//!
//! # 选谁
//!
//! 本表提供候选；消费方按实际物理视图、对象宽度和目标扩展选择。
//! 形状仅用于区分寄存器、立即数与内存，不能代替寄存器存储身份。
//!
//! - 来源是**寄存器或立即数**：值承载在寄存器里，**更宽的搬移同样正确**
//!   （x86 的 `mov rax, rcx` 搬 `i32` 实参不丢低位）⇒ 取**最窄的覆盖者**；
//! - 来源或目的是**内存**：内存操作数的宽度**必须精确**（用 512 位的 load 取 256 位的槽
//!   会越过槽界）⇒ 只取 `data_width == 请求宽度` 者。
//!
//! 同宽候选先选扩展要求更多的实现，再按声明序；所有要求都必须被请求满足。
//! 同宽纯搬运可以有多个编码实现，接受域重叠也不构成语义歧义；每条候选都须
//! 通过实际操作数及编码检查，失败继续下一条。没有可用候选时明确拒绝，
//! 不读取宿主 CPU，也不把生成期存在某指令当成当前请求可使用它。

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::Ident;

use super::InstInfo;
use crate::dsl::model::{OperandKind, OperandRole};

/// 值落点/来源的形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// 寄存器；具体接受域由操作数声明保留，允许跨物理文件联合槽。
    Reg,
    /// 立即数。
    Imm,
    /// 内存。
    Mem,
}

/// 一条搬运指令。
#[derive(Debug, Clone)]
pub(crate) struct MoveArm {
    /// 声明的数据宽度（位）。
    pub width: u16,
    /// 变体名（`Inst::` 后面的标识）。
    pub vn: Ident,
    /// 目的槽字段；运行期绑定从 MachineInst::operands 读取全部字段。
    pub dst: Ident,
    /// 来源槽字段。
    pub src: Ident,
    /// **额外的** Reg 输入槽（riscv `FSGNJ` 的第三槽）：填同一个源寄存器。
    pub extra: Vec<(Ident, u8)>,
    pub dst_shape: Shape,
    pub src_shape: Shape,
    /// 指令名（诊断）。
    pub inst: String,
    /// 请求必须全部满足的扩展；来源是指令本身，搬运不另建能力表。
    pub requires: Vec<String>,
}

impl MoveArm {
    /// 目的/来源表达式各求值一次，重复源字段共用来源；字段顺序由谱决定。
    pub(crate) fn construct(&self, dst: &TokenStream2, src: &TokenStream2) -> TokenStream2 {
        let vn = &self.vn;
        let dst_field = &self.dst;
        let src_field = &self.src;
        let extra = self
            .extra
            .iter()
            .map(|(field, _)| quote! { #field: __move_src });
        quote! {{
            let __move_dst = #dst;
            let __move_src = #src;
            Inst::#vn { #dst_field: __move_dst, #src_field: __move_src, #(#extra),* }
        }}
    }
}

/// 搬运族全表（由 `data_width` 派生）。
pub(crate) struct MoveTable {
    arms: Vec<MoveArm>,
}

impl MoveTable {
    /// 收集**声明了 `data_width`** 的指令。形状不构成纯搬运 ⇒ 生成期报错
    /// （写了 `data_width` 却不生效是最难查的一类错，宁可拒绝）。
    pub(crate) fn collect(infos: &[InstInfo]) -> Result<Self, String> {
        let mut arms = Vec::new();
        for info in infos {
            let Some(width) = info.inst.data_width else {
                continue;
            };
            arms.push(arm_of(info, width)?);
        }
        // data_width 声明纯搬运语义；相同对象宽度可以有多个等价编码。
        // 不按类别或最大位宽删候选，消费方检查真实接受域并按稳定顺序试编码。
        Ok(Self { arms })
    }

    /// 物理搬运不能按 GPR/FPR/VEC 名称猜共享文件；返回全部寄存器候选，
    /// 由调用者用真实存储区间验证两侧。排序与普通宽度分派保持相同规则。
    pub(crate) fn register_candidates(&self) -> Vec<&MoveArm> {
        let mut candidates: Vec<_> = self
            .arms
            .iter()
            .filter(|a| a.dst_shape == Shape::Reg && a.src_shape == Shape::Reg)
            .collect();
        candidates.sort_by_key(|a| (a.width, std::cmp::Reverse(a.requires.len())));
        candidates
    }

    /// 对象加载保留所有寄存器文件的候选，物理身份由消费方校验。
    pub(crate) fn load_candidates(&self) -> Vec<&MoveArm> {
        let mut candidates: Vec<_> = self
            .arms
            .iter()
            .filter(|a| a.dst_shape == Shape::Reg && a.src_shape == Shape::Mem)
            .collect();
        candidates.sort_by_key(|a| (a.width, std::cmp::Reverse(a.requires.len())));
        candidates
    }
}

/// 从指令的操作数结构派生一条搬运臂。
fn arm_of(info: &InstInfo, width: u16) -> Result<MoveArm, String> {
    let bad = |why: &str| {
        Err(format!(
            "[inst.<名>] \"{}\": `data_width = {width}` 只能写在**纯搬运**指令上（{}）——\
             方向/操作数集合/立即数由操作数结构派生，所以结构必须干净：一个目的槽 + 一个来源槽\
             （Reg 输入槽可以多一个，riscv `fsgnj` 那种自动填同一个源）",
            info.inst.name, why
        ))
    };
    // 索引一律是 **Reg 字段序号**（= `MachineInst::reg_field(i)` 的域：生成物里
    // `__reg_slot` 在**只含 Reg 字段**的数组上取值），不是操作数绝对序号。
    let mut dst: Option<(Ident, u8, Shape)> = None;
    let mut regs: Vec<(Ident, u8)> = Vec::new();
    let mut imm: Option<(Ident, u8)> = None;
    let mut mem: Option<(Ident, u8)> = None;
    let mut reg_seen = 0u8;
    for (_field, fid, slot, role) in info.operands.iter() {
        let kinds_ok = matches!(
            slot.kind,
            OperandKind::Reg | OperandKind::Imm | OperandKind::Mem
        );
        if !kinds_ok {
            return bad("有寄存器/立即数/内存之外的槽（标签、条件码…）");
        }
        // 目的 = 那个 `out`/`inout` 槽（**寄存器或内存**：store 的内存槽就是目的）。
        if matches!(role, OperandRole::Out | OperandRole::InOut) {
            if dst.is_some() {
                return bad("有多个目的槽");
            }
            match slot.kind {
                OperandKind::Reg => {
                    if slot.classes().is_none_or(|classes| classes.is_empty()) {
                        return bad("寄存器槽缺少非空的 `class`/`classes`");
                    }
                    dst = Some((fid.clone(), reg_seen, Shape::Reg));
                    reg_seen += 1;
                }
                OperandKind::Mem => dst = Some((fid.clone(), 0, Shape::Mem)),
                OperandKind::Imm => return bad("目的槽是立即数（立即数不能是搬移的目的）"),
                _ => unreachable!("上面已排除"),
            }
            continue;
        }
        match slot.kind {
            OperandKind::Reg => {
                if slot.classes().is_none_or(|classes| classes.is_empty()) {
                    return bad("寄存器槽缺少非空的 `class`/`classes`");
                }
                regs.push((fid.clone(), reg_seen));
                reg_seen += 1;
            }
            OperandKind::Imm => {
                if imm.is_some() {
                    return bad("有多个立即数槽");
                }
                imm = Some((fid.clone(), 0));
            }
            OperandKind::Mem => {
                if mem.is_some() {
                    return bad("有多个内存槽");
                }
                mem = Some((fid.clone(), 0));
            }
            _ => unreachable!("上面已排除"),
        }
    }
    let (dst_fid, _, dst_shape) = dst.ok_or_else(|| {
        format!(
            "[inst.<名>] \"{}\": `data_width` 需要恰好一个目的槽（`out`/`inout`），一条都没有",
            info.inst.name
        )
    })?;
    // 来源：寄存器 > 立即数 > 内存；三者互斥（混用说明这条指令不是纯搬运）。
    let kinds = [!regs.is_empty(), imm.is_some(), mem.is_some()]
        .iter()
        .filter(|b| **b)
        .count();
    if kinds == 0 {
        return bad("没有来源槽（`in`）");
    }
    if kinds > 1 {
        return bad("来源槽不止一类（寄存器/立即数/内存混用）");
    }
    if matches!(dst_shape, Shape::Mem) && regs.is_empty() {
        return bad("目的槽是内存，但来源不是寄存器（内存→内存之类）");
    }
    let (src_fid, src_shape);
    let mut extra = Vec::new();
    if !regs.is_empty() {
        let (f, _) = regs[0].clone();
        src_fid = f;
        src_shape = Shape::Reg;
        for (f, i) in regs.iter().skip(1) {
            extra.push((f.clone(), *i));
        }
    } else if let Some((f, _)) = imm {
        src_fid = f;
        src_shape = Shape::Imm;
    } else if let Some((f, _)) = mem {
        src_fid = f;
        src_shape = Shape::Mem;
    } else {
        unreachable!("kinds 已保证恰好一类来源");
    }
    Ok(MoveArm {
        width,
        vn: info.vn.clone(),
        dst: dst_fid,
        src: src_fid,
        extra,
        dst_shape,
        src_shape,
        inst: info.inst.name.clone(),
        requires: {
            let mut features = info.inst.requires.clone();
            features.sort();
            features.dedup();
            features
        },
    })
}
