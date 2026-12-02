//! 独立 LLVM 观察完整位模式和对象边界，错误分支不能仅凭进程退出零而通过。
use std::any::TypeId;
unsafe extern "C" {
    fn any_u32(value: u32) -> u32;
    fn any_u64(value: u64) -> u32;
    fn constant_type_id(out: *mut u128);
    fn constant_odd(out: *mut [u8; 19]);
    fn local_odd(out: *mut [u8; 19], first: u8);
    fn called_odd(out: *mut [u8; 19]);
    fn pointer_roundtrip(value: u32, out: *mut *const u8) -> u32;
}
fn main() {
    let mut checks = 0;
    for value in [0, 1, 91, u32::MAX, u32::MAX / 2] {
        assert_eq!(unsafe { any_u32(value) }, 5);
        assert_eq!(unsafe { any_u64(u64::from(value)) }, 5);
        checks += 2;
    }
    let mut actual = 0;
    unsafe { constant_type_id(&mut actual) };
    let expected = unsafe { std::mem::transmute::<TypeId, u128>(TypeId::of::<u32>()) };
    assert_eq!(actual, expected);
    checks += 1;
    let bytes: [u8; 19] = [
        0x91, 0x82, 0x73, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
    ];
    for call in [constant_odd, called_odd] {
        let mut out = [0xa7; 21];
        unsafe { call(out.as_mut_ptr().add(1).cast()) };
        assert_eq!(out[1..20], bytes);
        assert_eq!((out[0], out[20]), (0xa7, 0xa7));
        checks += 2;
    }
    for first in [0, 1, 91, u8::MAX] {
        let mut out = [0xa7; 21];
        unsafe { local_odd(out.as_mut_ptr().add(1).cast(), first) };
        let mut expected = bytes;
        expected[0] = first;
        assert_eq!(out[1..20], expected);
        assert_eq!((out[0], out[20]), (0xa7, 0xa7));
        checks += 2;
    }
    for value in [0, 1, 91, u32::MAX, u32::MAX / 2] {
        let mut pointer = std::ptr::null();
        assert_eq!(
            unsafe { pointer_roundtrip(value, &mut pointer) },
            value.wrapping_mul(3)
        );
        assert_eq!(unsafe { *pointer }, 91);
        checks += 1;
    }
    println!("transmute_checks={checks} all_transmute_controls_ok=true");
}
