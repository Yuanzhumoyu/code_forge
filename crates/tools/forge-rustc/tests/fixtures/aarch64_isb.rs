//! 每次只导出一条调用路径，让链接器移除另一条；没有来自启动代码的 ISB 可冒充被测指令。
#![no_std]
#![cfg_attr(explicit_isb, feature(stdarch_arm_barrier))]
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn barrier_probe() {
    #[cfg(explicit_isb)]
    unsafe {
        core::arch::aarch64::__isb(core::arch::aarch64::SY)
    }
    #[cfg(not(explicit_isb))]
    core::hint::spin_loop();
}
