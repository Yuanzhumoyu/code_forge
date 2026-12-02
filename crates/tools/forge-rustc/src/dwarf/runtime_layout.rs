//! 虚表 common header 索引取自 rustc；metadata 地址空间来自实际原语。
//! 这里只投影尺寸与对齐槽，不能用它推出 trait 的具体实现类型字段。

use super::object_layout::{RuntimeLayoutContract, RuntimeSlot};
use rustc_abi::Primitive;
use rustc_middle::ty::{self, TyCtxt};

pub(crate) fn runtime_layout_contract(
    tcx: TyCtxt<'_>,
    metadata: Primitive,
) -> Result<RuntimeLayoutContract, String> {
    let Primitive::Pointer(space) = metadata else {
        return Err("dynamic runtime layout metadata is not a vtable pointer".into());
    };
    // common header 的槽距遵从编译器虚表契约，不从 metadata 指针位宽反推。
    let word_bytes = tcx.data_layout.pointer_size().bytes();
    let usize = tcx
        .layout_of(ty::PseudoCanonicalInput {
            typing_env: ty::TypingEnv::fully_monomorphized(),
            value: tcx.types.usize,
        })
        .map_err(|error| format!("runtime debug usize layout: {error:?}"))?;
    let bytes = u8::try_from(usize.size.bytes())
        .map_err(|_| "runtime layout scalar exceeds descriptor width")?;
    let slot = |index: usize| -> Result<RuntimeSlot, String> {
        let index =
            u64::try_from(index).map_err(|_| "runtime vtable index exceeds layout capacity")?;
        let offset = index
            .checked_mul(word_bytes)
            .ok_or("runtime vtable slot offset overflows")?;
        Ok(RuntimeSlot { offset, bytes })
    };
    let contract = RuntimeLayoutContract {
        metadata_address_space: space.0,
        size: slot(ty::COMMON_VTABLE_ENTRIES_SIZE)?,
        align: slot(ty::COMMON_VTABLE_ENTRIES_ALIGN)?,
    };
    contract.validate()?;
    Ok(contract)
}
