use super::*;

/// Windows API 的 DWORD/BOOL 不随指针变宽；结构偏移与 usize 随目标布局变化。
/// 大端和非默认对齐用于揭露宿主布局依赖，不代表 Windows 存在这些发行目标。
#[test]
fn tls_records_and_ir_follow_target_layout() {
    for bits in [32u16, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let bytes = u32::from(bits / 8);
            for alignment in [bytes, 16] {
                let mut data = crate::types::data_layout_for(bits, endian, Mangling::WindowsCoff);
                data.pointer_layout.insert(0, (bytes, alignment));
                let target = TlsLayout::new(data, false).unwrap();
                let stride = u64::from(alignment);
                // IR 结构体成员推进使用 allocation_size：过对齐指针后的字段
                // 必须跨过其尾填充，不能按指针访问字节数定位下一字段。
                assert_eq!(target.process.offsets, [0, stride]);
                assert_eq!(target.process.size, (stride + 4).div_ceil(stride) * stride);
                assert_eq!(target.state.offsets, [0, stride, 2 * stride]);
                assert_eq!(target.state.size, 3 * stride);
                assert_eq!(&target.node.offsets[..3], &[0, stride, 2 * stride]);
                assert_eq!(target.node.offsets[3], 3 * stride);
                assert_eq!(target.node.offsets[4], 3 * stride + u64::from(bytes));
                let (initial, align) = target.process_data();
                assert_eq!(align, stride);
                assert!(initial.iter().all(|byte| *byte == 0));
                let mut table = FuncRefTable::default();
                for f in [
                    address(&mut table, &target),
                    thread::get(&mut table, &target),
                    thread::cleanup(&mut table, &target),
                ] {
                    let f = f.unwrap();
                    code_forge::ir::Verifier::with_ctx(f.types.clone())
                        .verify(&f)
                        .unwrap();
                    let types = f.types.borrow();
                    assert_eq!(types.data_layout.pointer_size(0), bytes);
                    for (_, inst) in f.dfg.insts() {
                        if inst.opcode == Opcode::GetElementPtr {
                            assert_eq!(f.dfg.value_type(inst.operands[1]), Some(target.size_ty));
                        }
                        if bits == 32 {
                            for value in inst.operands.iter().chain(&inst.results) {
                                assert_ne!(
                                    f.dfg.value_type(*value),
                                    Some(TypeId::I64),
                                    "32-bit TLS has no 64-bit ABI scalar"
                                );
                            }
                        }
                    }
                }
                let callback = thread::cleanup(&mut table, &target).unwrap();
                assert_eq!(callback.param_types(), [TypeId::PTR, TypeId::I8]);
                let addr = address(&mut table, &target).unwrap();
                assert_eq!(
                    addr.param_types(),
                    [TypeId::PTR, target.size_ty, target.size_ty]
                );
            }
        }
    }
}

#[test]
fn tls_rejects_layouts_outside_its_windows_contract() {
    for pointer in [
        None,
        Some((1, 1)),
        Some((2, 2)),
        Some((16, 16)),
        Some((4, 0)),
        Some((8, 3)),
    ] {
        let mut data = DataLayout::default();
        data.pointer_layout.remove(&0);
        if let Some(pointer) = pointer {
            data.pointer_layout.insert(0, pointer);
        }
        assert!(TlsLayout::new(data, false).is_err());
    }
}
