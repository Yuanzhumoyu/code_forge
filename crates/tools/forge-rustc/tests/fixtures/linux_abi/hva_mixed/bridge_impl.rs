// 每个有类型的入口由其调用者的生产者编译。跨合同只搬运指针，绝不将一种
// 按值函数指针强转为另一种。两个回调各自保留独立入口，不靠名字推断来源。
macro_rules! bridge_entry {
    ($t:ty, $entry:ident) => {
        #[cfg(bridge_in)]
        #[unsafe(export_name = concat!("__wrap_", stringify!($entry)))]
        pub unsafe extern "C" fn $entry(a: $t) -> $t {
            unsafe extern "C" {
                #[link_name = concat!("route_", stringify!($entry))]
                fn route(src: *const $t, dst: *mut $t);
            }
            let mut result = core::mem::MaybeUninit::<$t>::uninit();
            // route 的合同要求返回前完整写入一个有效的 T。
            unsafe {
                route(&raw const a, result.as_mut_ptr());
                result.assume_init()
            }
        }
        #[cfg(not(bridge_in))]
        #[unsafe(export_name = concat!("enter_", stringify!($entry)))]
        pub unsafe extern "C" fn $entry(src: *const $t, dst: *mut $t) {
            unsafe extern "C" {
                #[link_name = concat!("__real_", stringify!($entry))]
                fn raw(value: $t) -> $t;
            }
            // 对象来自同一源布局，具备 T 的对齐；调用及返回按目的侧合同编译。
            unsafe { dst.write(raw(src.read())) };
        }
    };
}
macro_rules! edge {
    ($t:ty, $direct:ident, $pointer:ident, $recv:ident, $alt:ident) => {
        bridge_entry!($t, $recv);
        bridge_entry!($t, $alt);
    };
}
