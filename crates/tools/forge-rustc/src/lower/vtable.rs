//! Vtable 生成（unsize cast）；身份和重定位由全局数据图统一维护。
use super::*;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(crate) fn gen_vtable(&mut self, ty: Ty<'tcx>, dyn_ty: Ty<'tcx>) -> Result<u32, ForgeError> {
        use rustc_middle::ty::TyKind;
        let trait_ref = match dyn_ty.kind() {
            TyKind::Dynamic(tt, _) => tt
                .principal()
                .map(|p| self.tcx.instantiate_bound_regions_with_erased(p)),
            _ => return Err(ForgeError::Message("vtable for non-trait dyn type".into())),
        };

        // 直接消费 rustc 的分配，包含 TraitVPtr 超 trait 链、drop、size/align 和方法指针。
        // 不再手工生成固定 8 字节/小端虚表；数据图负责递归指针与方法实例依赖。
        let alloc_id = self.tcx.vtable_allocation((ty, trait_ref));
        Ok(self.func_refs.intern_data(alloc_id))
    }
}
