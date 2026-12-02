//! 数据映射与代码映射分离：始终不可执行，只读对象初始化后撤销写权限。
use super::MemError;
use std::ptr::NonNull;

/// 独占数据映射。仅提供裸地址，避免生成代码写入时与安全 Rust 切片形成别名。
pub struct DataMemory {
    base: NonNull<u8>,
    address: NonNull<u8>,
    mapped_len: usize,
    size: usize,
    sealed: bool,
}

impl DataMemory {
    /// 分配零填充存储并复制初值。size 包括目标尾填充；零大小仍保留唯一有效地址。
    pub fn new(size: u64, alignment: u32, initial: &[u8]) -> Result<Self, MemError> {
        if !alignment.is_power_of_two() {
            return Err(MemError(
                "data alignment must be a nonzero power of two".into(),
            ));
        }
        let size = usize::try_from(size)
            .map_err(|_| MemError("data size exceeds host capacity".into()))?;
        if initial.len() > size {
            return Err(MemError("data initializer exceeds allocation".into()));
        }
        let align = usize::try_from(alignment)
            .map_err(|_| MemError("data alignment exceeds host capacity".into()))?;
        // 页不必大于目标对齐。保留 alignment-1 余量后，在同一映射内选择对齐地址；
        // 保护／释放总使用原始映射基址，不能把内部对齐地址交给 VirtualFree/munmap。
        let mapped_len = size
            .max(1)
            .checked_add(align - 1)
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(|| MemError("data mapping size overflow".into()))?;
        let base = allocate(mapped_len)?;
        let padding = (base.as_ptr() as usize).wrapping_neg() & (align - 1);
        // SAFETY: padding < alignment，映射为至少 size.max(1)+alignment-1 字节。
        let address = unsafe { NonNull::new_unchecked(base.as_ptr().add(padding)) };
        let memory = Self {
            base,
            address,
            mapped_len,
            size,
            sealed: false,
        };
        // SAFETY: 独占、可写、长度已验证的映射；OS 保证初始页为零。
        unsafe {
            std::ptr::copy_nonoverlapping(initial.as_ptr(), address.as_ptr(), initial.len());
        }
        Ok(memory)
    }

    /// 重定位写入只允许发生在私有可写阶段；不会给只读映射重新授予写权限。
    pub fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<(), MemError> {
        if self.sealed
            || offset
                .checked_add(bytes.len())
                .is_none_or(|end| end > self.size)
        {
            return Err(MemError(
                "data write exceeds allocation or mapping is sealed".into(),
            ));
        }
        // SAFETY: 范围已检查，当前映射仍可写；copy 允许源来自同一映射。
        unsafe {
            std::ptr::copy(
                bytes.as_ptr(),
                self.address.as_ptr().add(offset),
                bytes.len(),
            );
        }
        Ok(())
    }

    /// 链接完成后撤销写权限，任何失败仍由拥有者丢弃整个未发布映射。
    pub fn seal(&mut self) -> Result<(), MemError> {
        if !self.sealed {
            protect_read_only(self.base, self.mapped_len)?;
            self.sealed = true;
        }
        Ok(())
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.address.as_ptr()
    }
}

impl Drop for DataMemory {
    fn drop(&mut self) {
        // SAFETY: 独占的原始 OS 映射，仅在此释放一次。
        unsafe {
            release(self.base, self.mapped_len);
        }
    }
}

#[cfg(windows)]
fn allocate(size: usize) -> Result<NonNull<u8>, MemError> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
    };
    // SAFETY: 由 OS 选择地址，新建独占可读写、不可执行的提交页。
    let ptr = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    NonNull::new(ptr.cast()).ok_or_else(|| MemError(std::io::Error::last_os_error().to_string()))
}
#[cfg(unix)]
fn allocate(size: usize) -> Result<NonNull<u8>, MemError> {
    // SAFETY: 匿名私有映射，无文件，无固定地址；libc 使用构建目标的 off_t 和常量。
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(MemError(std::io::Error::last_os_error().to_string()));
    }
    let Some(ptr) = NonNull::new(ptr.cast::<u8>()) else {
        unsafe {
            libc::munmap(ptr, size);
        }
        return Err(MemError("null data mapping".into()));
    };
    Ok(ptr)
}
#[cfg(not(any(windows, unix)))]
fn allocate(_: usize) -> Result<NonNull<u8>, MemError> {
    Err(MemError(
        "data mappings are not implemented on this platform".into(),
    ))
}

#[cfg(windows)]
fn protect_read_only(base: NonNull<u8>, size: usize) -> Result<(), MemError> {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
    let mut old = 0;
    // SAFETY: base 是存活的独占数据映射；只撤销写权限，未授予执行权限。
    if unsafe { VirtualProtect(base.as_ptr().cast(), size, PAGE_READONLY, &mut old) } == 0 {
        return Err(MemError(std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}
#[cfg(unix)]
fn protect_read_only(base: NonNull<u8>, size: usize) -> Result<(), MemError> {
    // SAFETY: base 是 mmap 返回的页边界，size 是原始映射长度。
    if unsafe { libc::mprotect(base.as_ptr().cast(), size, libc::PROT_READ) } != 0 {
        return Err(MemError(std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}
#[cfg(not(any(windows, unix)))]
fn protect_read_only(_: NonNull<u8>, _: usize) -> Result<(), MemError> {
    Err(MemError(
        "data protection is not implemented on this platform".into(),
    ))
}

unsafe fn release(base: NonNull<u8>, size: usize) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        let _ = size;
        VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE);
    }
    #[cfg(unix)]
    unsafe {
        libc::munmap(base.as_ptr().cast(), size);
    }
    #[cfg(not(any(windows, unix)))]
    let _ = (base, size);
}

#[cfg(test)]
mod tests;
