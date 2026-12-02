//! 全局对象的可重定位描述；编译阶段没有宿主地址或目标内存分配。
use forge_ir::ir::symbol::SymbolInfo;
use forge_ir::{GlobalId, ImmStr, IrError, Module};
mod contract;
pub use contract::DataContract;

/// 初值与声明严格分开；零定义保留完整大小，不分配同样大的宿主零缓冲区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataInitializer {
    Declaration,
    Zero,
    Bytes(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataAccess {
    ReadOnly,
    ReadWrite,
}

/// 一个全局对象。字段中的大小／对齐均是目标字节单位，id 只在所属模块内有效。
#[derive(Clone, Debug)]
pub struct CompiledGlobal {
    pub id: GlobalId,
    pub name: ImmStr,
    pub addr_space: u32,
    /// 类型的访问大小，Bytes 初值必须与之完全一致。
    pub size: u64,
    /// 分配跨度包含类型尾填充，不能由初值 Vec 长度代替。
    pub allocation_size: u64,
    pub alignment: u32,
    pub access: DataAccess,
    pub initializer: DataInitializer,
    pub symbol: SymbolInfo,
    /// 独立于源类型库的存储契约，供链接前检查同名声明与定义。
    pub contract: DataContract,
    /// 模块作用域内的结构表达式；目标字节偏移和位宽不依赖宿主。
    pub relocations: Vec<forge_ir::DataRelocation>,
    pub is_ifunc: bool,
}

pub(super) fn compile_globals(module: &Module) -> Result<Vec<CompiledGlobal>, IrError> {
    let store = module.types.borrow();
    store.data_layout.validate()?;
    module
        .iter_globals()
        .map(|(id, global)| {
            let layout = store.layout(global.ty)?;
            if !layout.fixed {
                return Err(IrError::capability(
                    "GLOBAL_SCALABLE_STORAGE",
                    format!("global `{}` has no fixed storage layout", global.name),
                ));
            }
            if global.alignment != 0 && !global.alignment.is_power_of_two() {
                return Err(IrError::Semantic(format!(
                    "global `{}` has invalid alignment {}",
                    global.name, global.alignment
                )));
            }
            let alignment = layout.align.max(global.alignment);
            // 大对象可以交叉编译，但不能超出该地址空间能够表示的对象范围。
            let pointer_bits = u64::from(store.data_layout.pointer_size(global.addr_space)) * 8;
            if pointer_bits < 64 && u64::from(layout.allocation_size) >= (1u64 << pointer_bits) {
                return Err(IrError::Semantic(format!(
                    "global `{}` exceeds its target address space",
                    global.name
                )));
            }
            let initializer = match &global.init {
                None if global.init_expression.is_some() => {
                    return Err(IrError::Semantic(format!(
                        "global `{}` declaration has an initializer expression",
                        global.name
                    )));
                }
                None => DataInitializer::Declaration,
                Some(bytes) => {
                    if bytes.len() as u64 != u64::from(layout.size) {
                        return Err(IrError::Semantic(format!(
                            "global `{}` initializer has {} bytes, expected {}",
                            global.name,
                            bytes.len(),
                            layout.size
                        )));
                    }
                    if bytes.iter().all(|&byte| byte == 0) {
                        DataInitializer::Zero
                    } else {
                        DataInitializer::Bytes(bytes.clone())
                    }
                }
            };
            Ok(CompiledGlobal {
                id,
                name: global.name.clone(),
                addr_space: global.addr_space,
                size: u64::from(layout.size),
                allocation_size: u64::from(layout.allocation_size),
                alignment,
                access: if global.is_constant {
                    DataAccess::ReadOnly
                } else {
                    DataAccess::ReadWrite
                },
                initializer,
                symbol: global.symbol.clone(),
                contract: DataContract::read(&store, global, alignment)?,
                relocations: match &global.init_expression {
                    Some(forge_ir::ir::function::GlobalInitExpression::LinkTime {
                        relocations,
                        ..
                    }) => relocations.clone(),
                    _ => vec![],
                },
                is_ifunc: global.is_ifunc,
            })
        })
        .collect()
}
