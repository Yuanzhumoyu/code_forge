//! Forge 消费独立定义者的静态，同时引用其他 CGU 拥有的本地 TLS。
#![no_std]
#![feature(thread_local)]

unsafe extern "C" {
    #[thread_local]
    static mut IMPORTED_TLS: u32;
    static IMPORTED_DATA: u32;
}

mod storage {
    #[thread_local]
    pub static mut LOCAL_TLS: u32 = 11;
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_imported_tls() -> *mut u32 {
    &raw mut IMPORTED_TLS
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_imported_data() -> *const u32 {
    &raw const IMPORTED_DATA
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_local_tls() -> *mut u32 {
    &raw mut storage::LOCAL_TLS
}
