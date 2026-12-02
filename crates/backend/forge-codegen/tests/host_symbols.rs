//! 查询并调用系统真实符号；C 字符类型、返回值宽度与调用约定均取自宿主平台。
#![cfg(all(feature = "jit", any(windows, unix)))]

fn lookup(name: &str) -> Option<u64> {
    // 只使用装载器的宿主解析入口，机器模型没有编译请求，不发射或执行目标指令。
    // 因此这份符号查询契约可以在任意宿主架构运行。
    let loader = forge_codegen::jit::JitLoader::new(forge_codegen::x86::TargetMachine::new());
    loader.lookup_symbol(name)
}

#[test]
fn lookup_rejects_missing_symbols_and_interior_nul() {
    assert!(lookup("__forge_missing_process_symbol_7f8c9d").is_none());
    assert!(lookup("strlen\0another_symbol").is_none());
}

#[cfg(unix)]
#[test]
fn default_search_resolves_and_calls_the_real_libc_symbol() {
    let address = lookup("strlen").expect("宿主 libc 必须提供 strlen");
    // SAFETY: 名称和签名由 C 标准库约定确定，字符串有效且 NUL 结尾；库随进程存活。
    let length = unsafe {
        std::mem::transmute::<usize, unsafe extern "C" fn(*const libc::c_char) -> usize>(
            usize::try_from(address).unwrap(),
        )
    };
    assert_eq!(unsafe { length(c"forge-symbol".as_ptr()) }, 12);
}

#[cfg(windows)]
#[test]
fn default_search_resolves_and_calls_the_real_system_symbol() {
    let address = lookup("GetCurrentProcessId").expect("宿主系统库必须提供 GetCurrentProcessId");
    // SAFETY: 系统 SDK 的无参数 DWORD 签名，kernel32 随当前进程存活。
    let process_id = unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn() -> u32>(
            usize::try_from(address).unwrap(),
        )
    };
    assert_eq!(unsafe { process_id() }, std::process::id());
}
