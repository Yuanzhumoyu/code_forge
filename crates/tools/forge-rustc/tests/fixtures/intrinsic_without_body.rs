//! breakpoint 无后备函数体；后端必须报错，不能生成未定义的普通调用符号。
#![no_std]
#![feature(core_intrinsics)]
#![allow(internal_features)]

#[unsafe(no_mangle)]
pub extern "C" fn required_override() {
    core::intrinsics::breakpoint();
}
