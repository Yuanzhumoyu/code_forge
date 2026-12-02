//! TypeId 的位模式只在同一工具链和同一目标内比较，不假定跨版本稳定哈希。
use std::any::TypeId;
unsafe extern "C" {
    fn type_id_bytes(which: u32, constant: bool, out: *mut u8);
    fn mixed_type_id(out: *mut u8) -> u32;
    fn infallible_result(value: u32) -> u32;
}

fn main() {
    let ids = [
        TypeId::of::<u8>(),
        TypeId::of::<[u16; 7]>(),
        TypeId::of::<Option<&'static str>>(),
        TypeId::of::<Result<u32, std::convert::Infallible>>(),
    ];
    let size = std::mem::size_of::<TypeId>();
    let mut checks = 0;
    for (index, id) in ids.iter().enumerate() {
        let expected =
            unsafe { std::slice::from_raw_parts((id as *const TypeId).cast::<u8>(), size) };
        for constant in [false, true] {
            let mut output = vec![0xa7; size + 2];
            unsafe { type_id_bytes(index as u32, constant, output.as_mut_ptr().add(1)) };
            assert_eq!(&output[1..=size], expected);
            assert_eq!((output[0], output[size + 1]), (0xa7, 0xa7));
            checks += 1;
        }
    }
    let mut output = vec![0xa7; size + 2];
    assert_eq!(unsafe { mixed_type_id(output.as_mut_ptr().add(1)) }, 299);
    let expected =
        unsafe { std::slice::from_raw_parts((&ids[2] as *const TypeId).cast::<u8>(), size) };
    assert_eq!(&output[1..=size], expected);
    assert_eq!((output[0], output[size + 1]), (0xa7, 0xa7));
    checks += 1;
    for value in [0, 1, 91, u32::MAX, u32::MAX / 2] {
        assert_eq!(unsafe { infallible_result(value) }, value);
        checks += 1;
    }
    println!("constant_bottom_checks={checks} all_constant_bottom_controls_ok=true");
}
