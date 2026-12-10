//! 公共类型拼写。

use forge_ir::TypeId;
use forge_ir::ir::types::TypeStore;

pub(crate) fn fmt_type(store: &TypeStore, ty: TypeId) -> String {
    forge_ir_llvm_text::support::fmt_llvm_type(store, ty)
}
