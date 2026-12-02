//! 在真实生成序言／尾声中制造晚期错误，验证机器码与 CFI 一起提交。
use forge_codegen::{AllocResult, CodeSink, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass};
use forge_isa_runtime::machine::{saved_registers::SavedRegisters, stack::StackBase};

include!("isa/declarations/frame_transaction.rs");

fn allocation(machine: &machine::TargetMachine) -> AllocResult {
    let mut result = AllocResult::new();
    result.fixed_saved_registers = machine
        .frame_lowering()
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap(),
        )
        .unwrap();
    result
}

fn bad_saves(machine: &machine::TargetMachine) -> SavedRegisters {
    SavedRegisters::layout(
        [PReg::new(0, RegClass::GPR(32))],
        &machine.reg_info().register_topology(),
        0,
        StackBase::aligned(16).unwrap(),
        |_| Ok(1),
    )
    .unwrap()
}

#[test]
fn late_cfi_failure_discards_the_prologue_and_allows_a_clean_retry() {
    let machine = machine::TargetMachine::new();
    let frame = machine.frame_lowering();
    let valid = allocation(&machine);
    let mut bad = allocation(&machine);
    bad.saved_registers = bad_saves(&machine);
    let mut sink = CodeSink::new(Endianness::Big);
    let error = frame.emit_prologue(32, &bad, &mut sink).unwrap_err();
    assert!(error.to_string().contains("DWARF mapping"), "{error}");
    assert!(
        sink.bytes().is_empty(),
        "减栈、固定保存与 FP 建立也必须丢弃"
    );
    // 如果失败仅清理字节而保留 CFI，重试会触发“入口只能启动一次”。
    frame.emit_prologue(32, &valid, &mut sink).unwrap();
    frame.emit_epilogue(32, &valid, &mut sink).unwrap();
    let mut expected = CodeSink::new(Endianness::Big);
    frame.emit_prologue(32, &valid, &mut expected).unwrap();
    frame.emit_epilogue(32, &valid, &mut expected).unwrap();
    assert_eq!(sink.take_cfi().unwrap(), expected.take_cfi().unwrap());
    assert_eq!(sink.finish().unwrap().0, expected.finish().unwrap().0);
}

#[test]
fn late_epilogue_failure_preserves_existing_body_and_cfi_state() {
    let machine = machine::TargetMachine::new();
    let frame = machine.frame_lowering();
    let valid = allocation(&machine);
    let mut bad = allocation(&machine);
    bad.saved_registers = bad_saves(&machine);
    let mut sink = CodeSink::new(Endianness::Big);
    frame.emit_prologue(32, &valid, &mut sink).unwrap();
    let body = sink.bytes().to_vec();
    let error = frame.emit_epilogue(32, &bad, &mut sink).unwrap_err();
    assert!(error.to_string().contains("DWARF mapping"), "{error}");
    assert_eq!(sink.bytes(), body);
    frame.emit_epilogue(32, &valid, &mut sink).unwrap();
    let mut expected = CodeSink::new(Endianness::Big);
    frame.emit_prologue(32, &valid, &mut expected).unwrap();
    frame.emit_epilogue(32, &valid, &mut expected).unwrap();
    assert_eq!(sink.take_cfi().unwrap(), expected.take_cfi().unwrap());
    assert_eq!(sink.finish().unwrap().0, expected.finish().unwrap().0);
}

#[test]
fn failed_epilogue_jump_discards_encoder_bytes_and_pending_labels() {
    use forge_codegen::machine::encoder::{EncodeError, TargetEncoder};
    use std::sync::Arc;
    struct FailingEncoder;
    impl TargetEncoder for FailingEncoder {
        type Inst = forge_codegen::x86::Inst;
        fn encode(
            &self,
            _: &Self::Inst,
            _: &AllocResult,
            sink: &mut CodeSink,
        ) -> Result<(), EncodeError> {
            let label = sink.new_label();
            let site = sink.offset();
            sink.put_bytes(&[0xe9, 0, 0, 0, 0]);
            sink.use_label_at(site + 1, label, forge_codegen::RelocKind::REL4);
            Err(EncodeError::Other("simulated late jump error".into()))
        }
    }
    let machine = forge_codegen::x86::TargetMachine::new();
    let encoder: Arc<dyn TargetEncoder<Inst = forge_codegen::x86::Inst>> = Arc::new(FailingEncoder);
    let mut sink = CodeSink::new(Endianness::Little);
    sink.put1(0x90);
    let epilogue = sink.new_label();
    assert!(
        machine
            .frame_lowering()
            .emit_epilogue_jump(&encoder, &AllocResult::new(), epilogue, &mut sink,)
            .is_err()
    );
    assert_eq!(sink.bytes(), [0x90]);
    assert_eq!(sink.new_label(), forge_isa_runtime::LabelRef::Machine(1));
    let (bytes, relocs) = sink.finish().unwrap();
    assert_eq!(bytes, [0x90]);
    assert!(relocs.is_empty());
}
