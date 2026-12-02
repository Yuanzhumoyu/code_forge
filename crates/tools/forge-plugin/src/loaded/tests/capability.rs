//! 实际加载器与 C 服务器间传递能力；同名实例、宽字段、错误与所有权都走真实通路。
use super::*;
use forge_codegen::ir::Endianness;
use forge_codegen::{RelocKind, RelocPatcher};

pub(super) struct InstanceEncoder(pub u8);

fn unit(artifact: CompiledArtifact, name: &str) -> forge_codegen::CompiledModule {
    forge_codegen::CompiledModule::single(forge_codegen::CompiledUnit {
        id: forge_codegen::ir::FuncRef::new(0),
        name: name.into(),
        artifact,
        symbol: Default::default(),
    })
}

#[test]
fn remote_link_failure_rolls_back_new_module_and_releases_its_result() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    let mut jit = forge_codegen::jit::JitLoader::new(forge_codegen::x86::TargetMachine::new());
    let old = jit
        .install(unit(compile(&resources).unwrap(), "old"))
        .unwrap();
    let old_code = jit.function("old").unwrap().code.clone();
    let mut artifact = compile(&resources).unwrap();
    // 只测试链接，不执行这些字段字节；目标值很小，独立于宿主地址宽度。
    artifact.function.code = vec![0; 3];
    artifact.function.code_size = 3;
    artifact.function.relocations = vec![forge_codegen::Relocation {
        offset: 0,
        kind: RelocKind::absolute(3),
        endian: Endianness::Big,
        reloc: "".into(),
        symbol: forge_codegen::SymbolRef::named("opaque"),
        addend: 0,
    }];
    jit.register_external("opaque", 0x1234).unwrap();
    let mut link = jit.link_session();
    let pending = link.add(unit(artifact, "pending")).unwrap();
    MODE.store(12, Ordering::SeqCst);
    assert!(
        link.finish()
            .unwrap_err()
            .to_string()
            .contains("remote encoder rejected")
    );
    assert!(jit.module(pending).is_none());
    assert!(jit.module(old).is_some());
    assert_eq!(jit.function("old").unwrap().code, old_code);
    assert_eq!(
        CALLS.load(Ordering::SeqCst) - RELEASES.load(Ordering::SeqCst),
        1
    );
    drop(jit);
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        RELEASES.load(Ordering::SeqCst)
    );
}
impl RelocPatcher for InstanceEncoder {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        semantic: &str,
        value: i128,
        endian: Endianness,
    ) -> Result<(), IrError> {
        assert_eq!(kind, RelocKind::relative(field.len() as u32, -37));
        assert_eq!(semantic, "external-instance");
        let bytes = match endian {
            Endianness::Little => value.to_le_bytes(),
            Endianness::Big => value.to_be_bytes(),
        };
        for (index, byte) in field.iter_mut().enumerate() {
            *byte ^= bytes[index % bytes.len()] ^ self.0;
        }
        Ok(())
    }
}

#[test]
fn same_name_results_keep_distinct_encoders_and_arbitrary_field_widths() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    MODE.store(14, Ordering::SeqCst);
    let first = compile(&resources).unwrap();
    let second = compile(&resources).unwrap();
    assert_eq!(first.function.target.isa(), second.function.target.isa());
    assert_eq!(RELEASES.load(Ordering::SeqCst), 0);
    for (artifact, instance) in [(&first, 1), (&second, 2)] {
        for width in [1, 2, 3, 4, 8, 16, 24] {
            for endian in [Endianness::Little, Endianness::Big] {
                for value in [i128::MIN, -73, 0, i128::MAX] {
                    let kind = RelocKind::relative(width, -37);
                    let mut actual = vec![0x5a; width as usize];
                    let mut expected = actual.clone();
                    InstanceEncoder(instance)
                        .encode(&mut expected, kind, "external-instance", value, endian)
                        .unwrap();
                    artifact
                        .relocations
                        .patcher()
                        .unwrap()
                        .unwrap()
                        .encode(&mut actual, kind, "external-instance", value, endian)
                        .unwrap();
                    assert_eq!(actual, expected);
                }
            }
        }
    }
    // 临时字段结果逐个释放，两个编译句柄仍由两个产物独立拥有。
    assert_eq!(
        CALLS.load(Ordering::SeqCst) - RELEASES.load(Ordering::SeqCst),
        2
    );
    drop(first);
    drop(second);
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        RELEASES.load(Ordering::SeqCst)
    );
}

#[test]
fn remote_failure_panic_and_malformed_fields_leave_original_bytes_unchanged() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    let artifact = compile(&resources).unwrap();
    for mode in [11, 12, 13] {
        MODE.store(mode, Ordering::SeqCst);
        let mut field = [0x5a; 3];
        let error = artifact
            .relocations
            .patcher()
            .unwrap()
            .unwrap()
            .encode(&mut field, RelocKind::absolute(3), "", 42, Endianness::Big)
            .unwrap_err();
        assert!(!error.to_string().is_empty());
        assert_eq!(field, [0x5a; 3]);
    }
    MODE.store(0, Ordering::SeqCst);
    let mut field = [0; 3];
    artifact
        .relocations
        .patcher()
        .unwrap()
        .unwrap()
        .encode(
            &mut field,
            RelocKind::absolute(3),
            "",
            0x123456,
            Endianness::Big,
        )
        .unwrap();
    assert_eq!(field, [0x12, 0x34, 0x56]);
    drop(artifact);
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        RELEASES.load(Ordering::SeqCst)
    );
}

#[test]
fn executable_keeps_result_and_library_after_adapter_and_artifact_drop() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    let owner = Arc::new(());
    let lifetime = Arc::downgrade(&owner);
    let connection = connection(owner);
    let source =
        forge_codegen::ir::text::parse_module("define sysv64 void @empty() { entry: ret void }")
            .unwrap();
    let artifact = compile_request(
        &connection,
        "x86_64",
        &FunctionRequest {
            input: CompileInput::Module {
                module: &source,
                entry: forge_codegen::ir::FuncRef::new(0),
            },
            options: &CompileOptions::off(),
            abi: &forge_abi::builtin::registry().unwrap(),
            resources: &resources,
        },
    )
    .unwrap();
    drop(connection);
    let copy = artifact.clone();
    let mut jit = forge_codegen::jit::JitLoader::new(forge_codegen::x86::TargetMachine::new());
    jit.install(forge_codegen::CompiledModule::single(
        forge_codegen::CompiledUnit {
            id: forge_codegen::ir::FuncRef::new(0),
            name: "empty".into(),
            artifact,
            symbol: Default::default(),
        },
    ))
    .unwrap();
    drop(copy);
    assert!(jit.get_ptr("empty").is_some());
    assert!(lifetime.upgrade().is_some());
    assert_eq!(RELEASES.load(Ordering::SeqCst), 0);
    drop(jit);
    assert!(lifetime.upgrade().is_none());
    assert_eq!(RELEASES.load(Ordering::SeqCst), 1);
    assert_eq!(RELEASE_ACTIVE.load(Ordering::SeqCst), 0);
}
