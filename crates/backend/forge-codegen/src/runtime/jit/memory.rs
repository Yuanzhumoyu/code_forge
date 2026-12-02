//! 链接地址和工作存储是两种身份：客体映像不能把宿主指针当作目标地址。
//! 参照 LLVM JITLink 的 ExecutorAddr / WorkingMem；本机映射才授予执行能力。
use crate::TargetSpec;
use forge_ir::IrError;
use forge_isa_runtime::mem::ExecutableMemory;
use std::collections::HashMap;

/// 地址预留属于链接事务副本；失败时不推进已发布装载器的地址游标。
/// 不同指针域独立分配，不能让一次宽目标装载耗尽后续窄目标的地址空间。
#[derive(Clone, Default)]
pub(super) struct AddressSpace {
    next: HashMap<u32, u128>,
}

impl AddressSpace {
    pub fn allocate(&mut self, bits: u32, size: u64, alignment: u64) -> Result<u64, IrError> {
        if bits == 0 || alignment == 0 {
            return Err(IrError::Semantic("invalid JIT address layout".into()));
        }
        let next = self.next.entry(bits).or_insert(1);
        let alignment = u128::from(alignment);
        let start = *next + (alignment - *next % alignment) % alignment;
        let end = start + u128::from(size.max(1));
        // 重定位接口的地址载体为 u64；宽指针仍可使用其中的可表示地址，绝不截断。
        let limit = 1u128 << bits.min(u64::BITS);
        if end > limit {
            return Err(IrError::Emit(
                "JIT image address does not fit target pointer width".into(),
            ));
        }
        *next = end;
        Ok(start as u64)
    }
}

/// 客体代码只保存不可变字节，不建立可执行宿主映射。
pub(super) enum CodeMemory {
    Native(ExecutableMemory),
    Image(Box<[u8]>),
}

impl CodeMemory {
    pub fn new(size: usize, native: bool) -> Result<Self, IrError> {
        let bytes = vec![0; size];
        if native {
            ExecutableMemory::new_writable(&bytes)
                .map(Self::Native)
                .map_err(super::mem_to_compile_err)
        } else {
            Ok(Self::Image(bytes.into_boxed_slice()))
        }
    }

    pub fn as_ptr(&self) -> *const u8 {
        match self {
            Self::Native(memory) => memory.as_ptr(),
            Self::Image(bytes) => bytes.as_ptr(),
        }
    }

    pub fn finish(&mut self, bytes: &[u8]) -> Result<(), IrError> {
        match self {
            Self::Native(memory) => {
                // SAFETY: 独占 RW 映射尚未发布；长度等于构造请求，写完一次性封为 RX。
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), memory.query().1, bytes.len());
                }
                memory.seal().map_err(super::mem_to_compile_err)
            }
            Self::Image(image) => {
                image.copy_from_slice(bytes);
                Ok(())
            }
        }
    }
}

pub(super) fn native(target: &TargetSpec, host: Option<&super::HostAbi>) -> bool {
    host.is_some_and(|host| host.supports(target) && host.supports_features(target.features()))
}

pub(super) fn address_fits(address: u64, size: u64, bits: u32) -> bool {
    address != 0
        && bits != 0
        && address
            .checked_add(size.saturating_sub(1))
            .is_some_and(|last| bits >= u64::BITS || last < (1u64 << bits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_extent_alignment_and_failed_transaction_are_independent_of_host_width() {
        for bits in [8, 16, 32, 64, 128] {
            let mut published = AddressSpace::default();
            let first = published.allocate(bits, 3, 4).unwrap();
            assert_eq!(first, 4);
            let mut transaction = published.clone();
            assert_eq!(transaction.allocate(bits, 7, 8).unwrap(), 8);
            assert!(transaction.allocate(bits, u64::MAX, 1).is_err());
            // 失败事务不提交；成功重试取到相同地址，而非消耗失败预留。
            assert_eq!(published.allocate(bits, 7, 8).unwrap(), 8);
        }
        assert!(address_fits(255, 1, 8));
        assert!(!address_fits(255, 2, 8));
        assert!(!address_fits(256, 1, 8));
        assert!(!address_fits(u64::MAX, 2, 128));
    }
}
