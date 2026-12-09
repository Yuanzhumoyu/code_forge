//! 直接执行生产导出宏生成的 C 入口，验证胶水代码真正接通结果能力。
use forge_codegen::plugin_abi::*;
use forge_codegen::x86;

forge_codegen::export_isa_plugin!(x86, targets = ["plugin-export-test"]);

fn request(op: u32, bytes: &[u8]) -> (u64, u32, Vec<u8>) {
    let owner = RequestCancellation::new(&forge_codegen::CancellationToken::new());
    let signal = owner.as_raw();
    let handle = unsafe { __forge_plugin_request(op, bytes.as_ptr(), bytes.len(), &signal) };
    assert_ne!(handle, 0);
    let mut len = 0;
    let mut status = u32::MAX;
    let code =
        unsafe { __forge_plugin_read(handle, std::ptr::null_mut(), 0, &mut len, &mut status) };
    assert!(matches!(code, TRANSPORT_OK | BUFFER_TOO_SMALL));
    let mut bytes = vec![0; len];
    assert_eq!(
        unsafe {
            __forge_plugin_read(
                handle,
                bytes.as_mut_ptr(),
                bytes.len(),
                &mut len,
                &mut status,
            )
        },
        TRANSPORT_OK
    );
    (handle, status, bytes)
}

#[test]
fn exported_compile_handle_encodes_until_release_without_name_lookup() {
    // 独立固定现行协议版本，不能用生产常量互相佐证而漏掉版本迁移。
    assert_eq!(__forge_plugin_abi_version(), 36);
    let (handle, status, bytes) = request(OP_METADATA, &[]);
    assert_eq!(status, STATUS_OK);
    assert_eq!(decode_metadata(&bytes).unwrap().isa, "x86_64");
    assert_eq!(__forge_plugin_release(handle), TRANSPORT_OK);
    let (handle, status, bytes) = request(OP_INITIALIZE, &[]);
    assert_eq!((status, bytes), (STATUS_OK, vec![]));
    assert_eq!(__forge_plugin_release(handle), TRANSPORT_OK);
    let source =
        forge_ir_llvm_parser::parse_module("define sysv64 void @empty() { entry: ret void }")
            .unwrap();
    let frame = encode_request(
        &source,
        forge_ir::FuncRef::new(0),
        &forge_codegen::CompileOptions::off(),
        &forge_abi::builtin::registry().unwrap(),
    )
    .unwrap();
    let (compiled, status, bytes) = request(OP_COMPILE, &frame);
    assert_eq!(status, STATUS_OK, "{}", String::from_utf8_lossy(&bytes));
    assert!(!decode_compiled(&bytes).unwrap().function.code.is_empty());
    let field = encode_relocation_request(
        compiled,
        &[0; 3],
        forge_codegen::RelocKind::absolute(3),
        "",
        0x123456,
        forge_ir::Endianness::Big,
    )
    .unwrap();
    let (handle, status, bytes) = request(OP_ENCODE_RELOCATION, &field);
    assert_eq!((status, bytes), (STATUS_OK, vec![0x12, 0x34, 0x56]));
    assert_eq!(__forge_plugin_release(handle), TRANSPORT_OK);
    assert_eq!(__forge_plugin_release(compiled), TRANSPORT_OK);
    let runtime = encode_runtime_request(compiled, "missing").unwrap();
    let (handle, status, _) = request(OP_RESOLVE_RUNTIME, &runtime);
    assert_eq!(status, STATUS_ERROR);
    assert_eq!(__forge_plugin_release(handle), TRANSPORT_OK);
    let (handle, status, _) = request(OP_ENCODE_RELOCATION, &field);
    assert_eq!(status, STATUS_ERROR);
    assert_eq!(__forge_plugin_release(handle), TRANSPORT_OK);
}
