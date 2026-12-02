//! 数据对象的跨模块契约。所有布局来自目标 TypeStore，不从宿主地址或 ISA 名推导。
use super::DataAccess;
use crate::pipeline::type_contract::TypeContract;
use forge_ir::ir::symbol::TlsModel;
use forge_ir::{Endianness, GlobalVariable, IrError, TypeStore};

/// 声明与定义的自包含存储描述；类型名、局部编号、节名与初值不参与接口比较。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataContract {
    ty: TypeContract,
    endian: Endianness,
    addr_space: u32,
    // 全局自身的地址空间可能与内部指针字段不同，两者都必须被保留。
    pointer_layout: (u32, u32),
    access: DataAccess,
    tls_model: Option<TlsModel>,
    is_ifunc: bool,
    alignment: u32,
}

impl DataContract {
    pub(crate) fn read(
        store: &TypeStore,
        global: &GlobalVariable,
        alignment: u32,
    ) -> Result<Self, IrError> {
        Ok(Self {
            ty: TypeContract::read(store, global.ty, 0)?,
            endian: store.data_layout.endianness,
            addr_space: global.addr_space,
            pointer_layout: (
                store.data_layout.pointer_size(global.addr_space),
                store.data_layout.pointer_align(global.addr_space),
            ),
            access: if global.is_constant {
                DataAccess::ReadOnly
            } else {
                DataAccess::ReadWrite
            },
            tls_model: global.symbol.tls_model,
            is_ifunc: global.is_ifunc,
            alignment,
        })
    }

    /// 存储类型、字段偏移、访问大小、分配跨度、地址表示与可写性必须一致。
    /// 对象显式对齐单独处理：声明是下界，定义可以提供更高对齐；类型内部对齐仍精确比较。
    pub fn same_storage(&self, other: &Self) -> bool {
        self.ty == other.ty
            && self.endian == other.endian
            && self.addr_space == other.addr_space
            && self.pointer_layout == other.pointer_layout
            && self.access == other.access
            && self.tls_model == other.tls_model
            && self.is_ifunc == other.is_ifunc
    }

    /// 声明要求或定义保证的字节对齐，包含类型的自然对齐。
    pub fn alignment(&self) -> u32 {
        self.alignment
    }

    /// 初值字节已使用该端序，对象出口不得把它们重新解释为另一种目标布局。
    pub fn endianness(&self) -> Endianness {
        self.endian
    }
}
