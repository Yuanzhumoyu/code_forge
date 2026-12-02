use std::sync::OnceLock;

static CELL: OnceLock<u32> = OnceLock::new();

// 真实OnceLock泛型MIR保留Result<_, !>分支；重复调试声明来自内联标准库，不能删debug规避。
#[inline(never)]
pub fn once_value() -> u32 {
    *CELL.get_or_init(|| 42)
}

#[inline(never)]
pub fn io_error() -> i32 {
    std::io::Error::from_raw_os_error(5).raw_os_error().unwrap()
}
