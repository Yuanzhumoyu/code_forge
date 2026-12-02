//! 进程动态符号查询。后端专用运行时由 TargetMachine 的能力提供，不在这里列举。

/// 查询宿主已加载模块，不取得模块的拥有权；返回地址仍依赖宿主模块的存活期。
#[cfg(windows)]
pub(super) fn platform_symbol_lookup(name: &str) -> Option<u64> {
    use std::ffi::CString;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    let cname = CString::new(name).ok()?;
    // SAFETY: 字符串均以 NUL 结尾；GetModuleHandleA 只查询已加载模块，句柄仅在本次
    // GetProcAddress 中使用。系统库和当前进程在查询及后续进程运行期间持续存活。
    unsafe {
        let modules = [
            GetModuleHandleA(core::ptr::null()),
            GetModuleHandleA(c"kernel32.dll".as_ptr().cast()),
        ];
        for module in modules.into_iter() {
            if module.is_null() {
                continue;
            }
            if let Some(addr) = GetProcAddress(module, cname.as_ptr().cast()) {
                // 先取得宿主指针宽度的整数，再检查 JIT 地址域能完整表示该系统地址。
                return u64::try_from(addr as usize).ok();
            }
        }
        None
    }
}

#[cfg(unix)]
pub(super) fn platform_symbol_lookup(name: &str) -> Option<u64> {
    use std::ffi::CString;
    let cname = CString::new(name).ok()?;
    // SAFETY: 使用 libc 的目标 c_char 与 RTLD_DEFAULT；该常量在 Linux 是空指针，
    // 在 macOS 等系统是特殊句柄，不能将所有 Unix 平台统一写成 null。
    // 查询只返回已加载模块的符号，名字有效且以 NUL 结尾。
    unsafe {
        let addr = libc::dlsym(libc::RTLD_DEFAULT, cname.as_ptr());
        if addr.is_null() {
            None
        } else {
            Some(addr as u64)
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub(super) fn platform_symbol_lookup(_: &str) -> Option<u64> {
    // 没有系统装载器时仍可使用显式符号解析器；不假造 Unix ABI 或默认搜索句柄。
    None
}
