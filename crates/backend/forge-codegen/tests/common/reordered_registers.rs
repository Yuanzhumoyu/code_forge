//! 只反转具名视图目录，物理寄存器、分配顺序和编码器保持来自同一个后端。
//! ABI 绑定按名字解析，目录重排不应改变生成代码或跨实例调用契约。
use forge_codegen::machine::{
    isa_info::RegisterClassInfo,
    reg_info::{RegisterView, TargetRegInfo},
};
use forge_ir::{FrameAccess, PReg, RegClass, RegTopology, TypeId};
use std::sync::Arc;

type Reg = <forge_codegen::x86::TargetMachine as forge_codegen::TargetMachine>::Reg;
pub(super) struct Reordered(pub Arc<dyn TargetRegInfo<Reg = Reg>>);

impl TargetRegInfo for Reordered {
    type Reg = Reg;
    fn register_views(&self) -> Vec<RegisterView> {
        let mut views = self.0.register_views();
        views.reverse();
        views
    }
    fn register_topology(&self) -> RegTopology {
        self.0.register_topology()
    }
    fn link_register(&self) -> Option<PReg> {
        self.0.link_register()
    }
    fn num_gp_regs(&self) -> u32 {
        self.0.num_gp_regs()
    }
    fn num_fp_regs(&self) -> u32 {
        self.0.num_fp_regs()
    }
    fn reg_name(&self, reg: u32, class: RegClass) -> Option<&'static str> {
        self.0.reg_name(reg, class)
    }
    fn reg_by_name(&self, name: &str, class: RegClass) -> Option<u32> {
        self.0.reg_by_name(name, class)
    }
    fn register_classes(&self) -> Vec<RegisterClassInfo> {
        self.0.register_classes()
    }
    fn default_gpr_class(&self) -> RegClass {
        self.0.default_gpr_class()
    }
    fn default_fpr_class(&self) -> RegClass {
        self.0.default_fpr_class()
    }
    fn addr_class(&self) -> RegClass {
        self.0.addr_class()
    }
    fn value_gpr_class(&self) -> RegClass {
        self.0.value_gpr_class()
    }
    fn value_fpr_class(&self) -> RegClass {
        self.0.value_fpr_class()
    }
    fn slot_bytes(&self) -> u16 {
        self.0.slot_bytes()
    }
    fn vector_tiers(&self) -> &[u16] {
        self.0.vector_tiers()
    }
    fn wide_vector_bytes(&self) -> &'static [u16] {
        self.0.wide_vector_bytes()
    }
    fn class_for_type(&self, ty: TypeId, types: &forge_ir::TypeStore) -> Option<RegClass> {
        self.0.class_for_type(ty, types)
    }
    fn type_map(&self) -> &'static [(TypeId, RegClass)] {
        self.0.type_map()
    }
    fn reg_class_width(&self, class: RegClass) -> u8 {
        self.0.reg_class_width(class)
    }
    fn sp_reg(&self) -> FrameAccess<Reg> {
        self.0.sp_reg()
    }
    fn fp_reg(&self) -> Option<Reg> {
        self.0.fp_reg()
    }
    fn allocatable_gp_order(&self) -> Vec<u32> {
        self.0.allocatable_gp_order()
    }
    fn allocatable_fp_order(&self) -> Vec<u32> {
        self.0.allocatable_fp_order()
    }
    fn scratch_regs(&self) -> Vec<PReg> {
        self.0.scratch_regs()
    }
    fn callee_saved(&self) -> Vec<u32> {
        self.0.callee_saved()
    }
    fn callee_save_slots(&self) -> u32 {
        self.0.callee_save_slots()
    }
}
