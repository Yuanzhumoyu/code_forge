//! 复用 ARMv8.0 执行入口和目标 core；检查 volatile 字节范围与宽值，不依赖 LSE。
pub(super) const SOURCE: &str = r#"
#![no_std]
#![feature(core_intrinsics)]
use core::ptr::{read_volatile, write_volatile};
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[inline(never)] unsafe fn wide(src: *const u128, dst: *mut u128) { unsafe {
    let value = read_volatile(src); write_volatile(dst, value);
} }
#[inline(never)] unsafe fn odd(src: *const [u8; 17], dst: *mut [u8; 17]) { unsafe {
    let value = read_volatile(src); write_volatile(dst, value);
} }
#[unsafe(no_mangle)] pub extern "C" fn forge_entry() -> u64 { unsafe {
    let mut bytes = [0xa5u8; 8];
    let ptr = bytes.as_mut_ptr();
    write_volatile(ptr.add(2), 0x39);
    if read_volatile(ptr.add(2)) != 0x39 || bytes[1] != 0xa5 || bytes[3] != 0xa5 { return 1; }
    let mut half = [0xa5a5u16; 3];
    write_volatile(half.as_mut_ptr().add(1), 0x1234);
    if read_volatile(half.as_ptr().add(1)) != 0x1234 || half[0] != 0xa5a5 || half[2] != 0xa5a5 { return 2; }
    let mut words = [0xa5a5a5a5u32; 3];
    write_volatile(words.as_mut_ptr().add(1), 0x12345678);
    if read_volatile(words.as_ptr().add(1)) != 0x12345678 || words[2] != 0xa5a5a5a5 { return 3; }
    let mut value = 0u64; write_volatile(&mut value, 0x123456789abcdef0);
    if read_volatile(&value) != 0x123456789abcdef0 { return 4; }
    let mut flag = false; write_volatile(&mut flag, true); if !read_volatile(&flag) { return 5; }
    let mut address = core::ptr::null_mut(); write_volatile(&mut address, ptr);
    if read_volatile(&address) != ptr { return 6; }
    let mut float = 0f64; write_volatile(&mut float, -3.25); if read_volatile(&float) != -3.25 { return 7; }
    let input = (0x1234_5678_9abc_def0u128 << 64) | 0x0fed_cba9_8765_4321u128; let mut output = 0u128;
    wide(&input, &mut output); if output != input { return 8; }
    let input = [0x39u8; 17]; let mut output = [0u8; 19];
    odd(&input, output.as_mut_ptr().add(1).cast());
    if output[0] != 0 || output[1] != 0x39 || output[17] != 0x39 || output[18] != 0 { return 9; }
    let input = [0xa5u8, 0x12, 0x34, 0x56, 0x78, 0xa5]; let mut output = [0xccu8; 6];
    let v = core::intrinsics::unaligned_volatile_load(input.as_ptr().add(1).cast::<u32>());
    core::intrinsics::unaligned_volatile_store(output.as_mut_ptr().add(1).cast::<u32>(), v);
    if output[0] != 0xcc || output[1] != 0x12 || output[4] != 0x78 || output[5] != 0xcc { return 10; }
    write_volatile(core::ptr::dangling_mut::<()>(), ());
    read_volatile(core::ptr::dangling::<()>());
    0
} }
"#;
