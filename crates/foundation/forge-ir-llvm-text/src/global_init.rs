//! 目标字节到文本；按统一布局跳过 padding，标量按目标端序解释。

use crate::global_render::render;
use forge_ir::entity::TypeId;
use forge_ir::ir::types::TypeStore;

/// 全局初始化字节 → 文本初值；解析器 crate 的常量表达式路径复用。
pub fn format(store: &TypeStore, ty: TypeId, init: &[u8]) -> String {
    match render(store, ty, init) {
        Ok(text) => text,
        // Display 也用于诊断损坏 IR；错误不得变成越界读取或貌似合法的常量。
        Err(detail) => format!("<invalid-initializer:{detail}>"),
    }
}
