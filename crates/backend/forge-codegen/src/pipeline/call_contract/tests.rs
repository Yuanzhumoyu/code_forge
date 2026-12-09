use super::*;

#[test]
fn explicit_types_are_checked_for_each_pointer_width_and_endian() {
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
            for (actual, accepted) in [("ptr", true), ("i32", false)] {
                let module = forge_ir_llvm_parser::parse_module(&format!(
                    "define void @f(ptr %target, {actual} %value) {{ entry: call void (ptr) %target({actual} %value) ret void }}"
                )).unwrap();
                let function = module.get_function(forge_ir::FuncRef::new(0));
                {
                    let mut store = function.types.borrow_mut();
                    store.data_layout.pointer_layout.insert(0, (bytes, bytes));
                    store.data_layout.endianness = endian;
                }
                // 同宽整数仍不是指针，类型判定不能依赖宿主 usize 或 GPR 位宽。
                assert_eq!(
                    local(function).is_ok(),
                    accepted,
                    "{bytes}/{endian:?}/{actual}"
                );
            }
        }
    }
}
