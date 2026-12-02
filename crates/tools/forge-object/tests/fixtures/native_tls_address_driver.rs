//! LLVM 只编译独立消费者；四种取址函数均来自 Forge，核对同一线程的共享 TLS 身份。
#![feature(thread_local)]
use std::sync::{Arc, Barrier};

unsafe extern "C" {
    #[thread_local]
    static mut forge_tls_state: i64;
    fn forge_tls_general_dynamic() -> *mut i64;
    fn forge_tls_local_dynamic() -> *mut i64;
    fn forge_tls_initial_exec() -> *mut i64;
    #[cfg(not(forge_tls_shared))]
    fn forge_tls_local_exec() -> *mut i64;
}

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" {
    fn forge_tls_win64_dynamic() -> *mut i64;
}

// 主程序覆盖四模型，共享库覆盖三种可用模型；x86 另覆盖 Win64 → SysV64 的真实入口。
const ADDRESS_COUNT: usize =
    if cfg!(forge_tls_shared) { 3 } else { 4 } + cfg!(target_arch = "x86_64") as usize;

fn addresses() -> [*mut i64; ADDRESS_COUNT] {
    // 返回的地址只在当前线程使用；线程之间只传数值作身份比较，不跨线程解引用。
    unsafe {
        [
            forge_tls_general_dynamic(),
            forge_tls_local_dynamic(),
            forge_tls_initial_exec(),
            #[cfg(not(forge_tls_shared))]
            forge_tls_local_exec(),
            #[cfg(target_arch = "x86_64")]
            forge_tls_win64_dynamic(),
        ]
    }
}

fn check(expected: i64) -> usize {
    let pointers = addresses();
    let llvm = &raw mut forge_tls_state;
    for pointer in pointers {
        assert_eq!(pointer, llvm);
        assert_eq!(unsafe { pointer.read() }, expected);
    }
    llvm as usize
}

#[test]
fn all_models_share_identity_with_an_external_llvm_access() {
    check(17);
    for (index, address) in addresses().into_iter().enumerate() {
        unsafe {
            address.write(31 + index as i64);
        }
        check(31 + index as i64);
    }
    unsafe {
        forge_tls_state = 17;
    }
}

#[test]
fn concurrent_threads_keep_stable_disjoint_instances() {
    let barrier = Arc::new(Barrier::new(5));
    let threads: Vec<_> = (1..=4)
        .map(|value| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                check(17);
                unsafe {
                    forge_tls_general_dynamic().write(value);
                }
                let before = check(value);
                barrier.wait();
                // 所有线程同时存活并写入后复核，不能用依次退出证明隔离。
                barrier.wait();
                assert_eq!(check(value), before);
                before
            })
        })
        .collect();
    barrier.wait();
    let main = check(17);
    barrier.wait();
    let addresses: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    for (index, address) in addresses.iter().enumerate() {
        assert_ne!(*address, main);
        assert!(!addresses[index + 1..].contains(address));
    }
}

#[test]
fn later_threads_start_from_the_original_initializer() {
    for value in 1..=16 {
        std::thread::spawn(move || {
            check(17);
            unsafe {
                forge_tls_local_dynamic().write(value);
            }
            check(value);
        })
        .join()
        .unwrap();
    }
}
