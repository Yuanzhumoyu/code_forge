//! 独立的窄指针／大端目标，覆盖 VCode 之外的帧、地址物化和探测发射。
use forge_codegen::machine::encoder::TargetEncoder;
use forge_codegen::{AllocResult, CodeSink, TargetFeatures, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass};
use forge_isa_runtime::machine::{frame::FrameAddress, stack::StackBase};

include!("isa/declarations/emission_features.rs");

fn features(names: &[&str]) -> TargetFeatures {
    TargetFeatures::from_names(names.iter().copied()).unwrap()
}

fn sink(names: &[&str]) -> CodeSink {
    CodeSink::with_target_features(Endianness::Big, features(names))
}

#[test]
fn checked_encoder_and_nested_transactions_share_the_request() {
    // 手写包装不覆盖 encode_to_bytes，验证 trait 默认纯编码入口也允许扩展。
    struct DelegatingEncoder;
    impl TargetEncoder for DelegatingEncoder {
        type Inst = narrow::Inst;
        fn encode(
            &self,
            inst: &Self::Inst,
            allocation: &AllocResult,
            sink: &mut CodeSink,
        ) -> Result<(), forge_codegen::EncodeError> {
            narrow::Encoder.encode(inst, allocation, sink)
        }
    }
    let machine = narrow::TargetMachine::new();
    let instruction = narrow::Inst::Addi {
        dst: narrow::Reg::A0,
        src: narrow::Reg::A1,
        imm: 3,
    };
    let allocation = AllocResult::new();
    let bytes = machine
        .encoder()
        .encode_to_bytes(&instruction, &allocation)
        .unwrap();
    assert_eq!(bytes, [0, 3, 8, 1]);
    assert_eq!(
        DelegatingEncoder
            .encode_to_bytes(&instruction, &allocation)
            .unwrap(),
        bytes
    );
    let mut baseline = sink(&[]);
    baseline.put1(0xaa);
    let error = machine
        .encoder()
        .encode(&instruction, &allocation, &mut baseline)
        .unwrap_err();
    assert!(error.to_string().contains("addr16"));
    assert_eq!(baseline.bytes(), [0xaa]);
    let result = baseline.transaction(|staged| {
        staged.transaction(|inner| machine.encoder().encode(&instruction, &allocation, inner))
    });
    assert!(result.is_err());
    assert_eq!(baseline.bytes(), [0xaa]);
    let mut enabled = sink(&["addr16"]);
    enabled
        .transaction(|staged| {
            staged.transaction(|inner| machine.encoder().encode(&instruction, &allocation, inner))
        })
        .unwrap();
    assert_eq!(enabled.bytes(), bytes);
}

#[test]
fn spill_candidates_respect_features_and_discard_failed_address_prefixes() {
    let machine = narrow::TargetMachine::new();
    let frame = machine.frame_lowering();
    let reg = PReg::new(4, RegClass::GPR(16));
    for load in [false, true] {
        let emit = |address, sink: &mut CodeSink| {
            if load {
                frame.emit_spill_load(reg, address, 2, sink)
            } else {
                frame.emit_spill_store(reg, address, 2, sink)
            }
        };
        // 相同成本先试 FP 扩展模板，缺能力时继续尝试基线 SP 模板。
        let mut baseline = sink(&[]);
        emit(
            FrameAddress {
                fp: Some(12),
                sp: Some(12),
            },
            &mut baseline,
        )
        .unwrap();
        assert_eq!(baseline.bytes(), [0, 6, 0x3c, if load { 5 } else { 6 }]);
        // 没有 SP 坐标时，不可用候选不能伪造基线成功。
        let before = baseline.bytes().to_vec();
        assert!(emit(FrameAddress::from_fp(12), &mut baseline).is_err());
        assert_eq!(baseline.bytes(), before);
        // 地址已能编码，后续访存缺能力也必须丢弃整个地址前缀。
        let mut address_only = sink(&["addr16"]);
        address_only.put1(0x99);
        assert!(emit(FrameAddress::from_fp(-17), &mut address_only).is_err());
        assert_eq!(address_only.bytes(), [0x99]);
        let mut access_only = sink(&["transfer24"]);
        assert!(emit(FrameAddress::from_fp(-17), &mut access_only).is_err());
        assert!(access_only.bytes().is_empty());
        let mut enabled = sink(&["addr16", "transfer24"]);
        emit(FrameAddress::from_fp(-17), &mut enabled).unwrap();
        // 三条四位有符号地址加法：-8、-8、-1，然后零偏移访存。
        assert_eq!(enabled.bytes().len(), 16);
        assert_eq!(enabled.bytes()[15], if load { 2 } else { 3 });
    }
}

fn allocation(machine: &wide::TargetMachine) -> AllocResult {
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = machine
        .frame_lowering()
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap(),
        )
        .unwrap();
    // 输入计划提供实际入口栈同余，并让探测临时保存覆盖两个参数与链接值。
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &forge_codegen::x86::TargetMachine::new(),
        &forge_abi::builtin::registry().unwrap(),
        "win64",
        &forge_abi::Signature::new(vec![], None),
        forge_abi::TyView::ptr(8),
    )
    .unwrap();
    plan.callee_saved.regs.clear();
    plan.hidden.context = Some(forge_abi::RegRef::new(0, 0, RegClass::GPR(32), "A0"));
    plan.hidden.variadic.push(forge_abi::VariadicValue {
        reg: forge_abi::RegRef::new(1, 1, RegClass::GPR(32), "A1"),
        carrier: forge_abi::Carrier::Integer { bits: 8 },
        bytes: vec![0],
    });
    allocation.call_layout = Some(plan);
    allocation
}

const ALL: &[&str] = &[
    "frame32",
    "save32",
    "probe.address16",
    "probe.size24",
    "probe.call8",
    "return32",
];

#[test]
fn late_probe_failure_rolls_back_bytes_relocations_and_cfi() {
    let machine = wide::TargetMachine::new();
    let frame = machine.frame_lowering();
    let allocation = allocation(&machine);
    for missing in [
        "frame32",
        "save32",
        "probe.address16",
        "probe.size24",
        "probe.call8",
    ] {
        let available: Vec<_> = ALL
            .iter()
            .copied()
            .filter(|name| *name != missing)
            .collect();
        let mut denied = sink(&available);
        assert!(
            frame.emit_prologue(80, &allocation, &mut denied).is_err(),
            "{missing}"
        );
        assert!(denied.bytes().is_empty(), "{missing}");
        assert!(denied.take_cfi().unwrap().is_none(), "{missing}");
        assert!(denied.finish().unwrap().1.is_empty(), "{missing}");
    }
    let mut enabled = sink(ALL);
    frame.emit_prologue(80, &allocation, &mut enabled).unwrap();
    frame.emit_epilogue(80, &allocation, &mut enabled).unwrap();
    assert!(!enabled.take_cfi().unwrap().unwrap().rows.is_empty());
    assert_eq!(enabled.finish().unwrap().1.len(), 1);
}

#[test]
fn return_requirement_is_checked_after_epilogue_restore_without_partial_commit() {
    let machine = wide::TargetMachine::new();
    let frame = machine.frame_lowering();
    let allocation = allocation(&machine);
    let mut denied = sink(&["frame32", "save32"]);
    frame.emit_prologue(16, &allocation, &mut denied).unwrap();
    let before = denied.bytes().to_vec();
    let error = frame
        .emit_epilogue(16, &allocation, &mut denied)
        .unwrap_err();
    assert!(error.to_string().contains("return32"), "{error}");
    assert_eq!(denied.bytes(), before);
    let cfi = denied.take_cfi().unwrap();
    let mut expected = sink(ALL);
    frame.emit_prologue(16, &allocation, &mut expected).unwrap();
    assert_eq!(cfi, expected.take_cfi().unwrap());
}

#[test]
fn compile_session_propagates_features_to_the_generated_epilogue() {
    use forge_codegen::{CompileOptions, CompileSession, VerifyLevel};
    use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext};
    // 无参数／返回值不依赖池；独立测试约定仅提供栈契约，避免全局注册。
    let mut registry = forge_abi::AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = "feature16"
position = "by_class"
int_pool = "int"
stack_align = 2
stack = { slot_bytes = 2, first_offset_slots = 0 }
classify = []
ret_classify = []
fallback = { stack = {} }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml("isa = 'demo16'\nconv = 'feature16'\n[pools]\nint = ['A0']\n")
        .unwrap();
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (2, 2));
    let mut b = FunctionBuilder::new(
        "entry",
        types,
        FunctionSignature::new(&[], &[]).with_calling_convention(CallConvId::named("feature16")),
    );
    b.create_entry_block();
    b.ret(&[]);
    let source = b.finish().unwrap();
    for names in [&[][..], &["return16"][..]] {
        let context = forge_codegen::CompileContext::new(
            std::sync::Arc::new(compiled::TargetMachine::new()),
            CompileOptions::off()
                .with_verify(VerifyLevel::Off)
                .with_target_features(features(names)),
        )
        .with_abi_registry(std::sync::Arc::new(registry.clone()));
        let result = CompileSession::from_context(std::sync::Arc::new(context)).compile(&source);
        if names.is_empty() {
            assert!(result.unwrap_err().to_string().contains("return16"));
        } else {
            let forge_codegen::CompiledArtifact {
                function,
                signature,
                ..
            } = result.unwrap();
            assert_eq!(function.code, [1, 0, 0, 0]);
            assert_eq!(signature.target.features(), &features(names));
        }
    }
}
