//! 后端提供的进程内运行时符号。名称、地址与保活资源作为一份不可变能力交付。

use forge_ir::{ImmStr, IrError};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

/// 已验证结构的本机地址表；不推导目标 ISA、调用约定或函数签名。
///
/// 提供者必须保证地址适用于所选后端在当前进程中的执行协议。地址可能是数据，
/// 也可能是使用专用寄存器协议的汇编入口，不能统一视为 C 函数。
/// 所有者须保活全部地址依赖的库／映射；静态链接代码可使用 `Arc::new(())`。
/// 字段不公开，创建后不能替换定义或提前释放所有者。
pub struct RuntimeSymbols {
    symbols: HashMap<ImmStr, NonZeroUsize>,
    _owner: Arc<dyn Send + Sync>,
}

impl RuntimeSymbols {
    /// 一次验证整张表；拒绝空名、内嵌 NUL、零地址及重复定义，不能静默覆盖。
    /// 地址使用本机 `usize`，避免把目标指针宽度或固定 64 位当作进程地址布局。
    pub fn new(
        symbols: impl IntoIterator<Item = (ImmStr, usize)>,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, IrError> {
        let mut table = HashMap::new();
        for (name, address) in symbols {
            let address = NonZeroUsize::new(address).ok_or_else(|| {
                IrError::Semantic(format!("zero runtime symbol address for {name}"))
            })?;
            if name.is_empty() || name.as_bytes().contains(&0) {
                return Err(IrError::Semantic("invalid runtime symbol name".into()));
            }
            if table.insert(name.clone(), address).is_some() {
                return Err(IrError::Semantic(format!(
                    "duplicate runtime symbol {name}"
                )));
            }
        }
        Ok(Self {
            symbols: table,
            _owner: owner,
        })
    }

    pub fn lookup(&self, name: &str) -> Option<usize> {
        self.symbols.get(name).map(|address| address.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_tables_are_rejected_before_publication() {
        for entries in [
            vec![("", 1)],
            vec![("a\0b", 1)],
            vec![("a", 0)],
            vec![("a", 1), ("a", 2)],
        ] {
            assert!(
                RuntimeSymbols::new(
                    entries
                        .into_iter()
                        .map(|(name, address)| (name.into(), address)),
                    Arc::new(()),
                )
                .is_err()
            );
        }
    }
}
