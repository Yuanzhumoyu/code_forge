//! LLVM 独立取址与 Forge 取址必须观察同一线程实例，后续线程重新取得定义者初值。
#![feature(thread_local)]

unsafe extern "C" {
    #[thread_local]
    static mut IMPORTED_TLS: u32;
    static IMPORTED_DATA: u32;
    fn forge_imported_tls() -> *mut u32;
    fn forge_imported_data() -> *const u32;
    fn forge_local_tls() -> *mut u32;
}

fn check_thread(value: u32) {
    unsafe {
        let imported = forge_imported_tls();
        let local = forge_local_tls();
        assert_eq!(imported, &raw mut IMPORTED_TLS);
        assert_eq!(forge_imported_data(), &raw const IMPORTED_DATA);
        assert_eq!(*forge_imported_data(), 29);
        assert_eq!(*imported, 73);
        assert_eq!(*local, 11);
        *imported = value;
        *local = value + 1;
        assert_eq!(*(&raw const IMPORTED_TLS), value);
        assert_eq!(*forge_imported_tls(), value);
        assert_eq!(*forge_local_tls(), value + 1);
    }
}

#[test]
fn native_static_declarations_share_identity_and_thread_initialization() {
    check_thread(101);
    for value in [203, 307] {
        std::thread::spawn(move || check_thread(value))
            .join()
            .unwrap();
    }
    unsafe {
        assert_eq!(*forge_imported_tls(), 101);
        assert_eq!(*forge_local_tls(), 102);
    }
}
