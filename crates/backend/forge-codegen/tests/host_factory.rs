//! 普通宏宿主直接附带能力工厂：不进入发行清单，不调用进程级注册函数。
use forge_isa_runtime::machine::call_plan::{CallPlanError, CallRequest};
use forge_isa_runtime::machine::host::HostAbi;
use forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols;
use forge_isa_runtime::machine::target::TargetMachine;
use std::sync::Arc;

include!("isa/declarations/host_factory.rs");

fn runtime() -> Option<Arc<RuntimeSymbols>> {
    // 只查地址，不在 16 位玩具 ISA 上执行本机函数。
    Some(Arc::new(
        RuntimeSymbols::new(
            [("external-helper".into(), runtime as *const () as usize)],
            Arc::new(()),
        )
        .unwrap(),
    ))
}

fn reference() -> Option<Arc<HostAbi>> {
    // 玩具机器不在本进程执行。这里验证跨 crate 生成接线和窄指针拒绝，
    // planner 若意外被调用即报错，不能用假计划绕过验证。
    Some(Arc::new(HostAbi::new(
        "demo16",
        "custom-c",
        Arc::new(|_: &CallRequest| Err(CallPlanError::NoPlanner)),
        forge_isa_runtime::TargetFeatures::from_names(["demo16.ext24"]).unwrap(),
        forge_isa_runtime::machine::host::HostEnvironment::native(),
    )))
}

#[test]
fn generated_machine_delegates_to_its_own_factory() {
    let machine = external_host_factory::TargetMachine::new();
    assert_eq!(
        machine.runtime_symbols().unwrap().lookup("external-helper"),
        Some(runtime as *const () as usize)
    );
    let host = machine.host_abi().expect("直接取得外部工厂提供的能力");
    assert_eq!(host.convention(), "custom-c");
    assert!(host.supports_features(
        &forge_isa_runtime::TargetFeatures::from_names(["demo16.ext24"]).unwrap()
    ));
    assert!(!host.supports_features(
        &forge_isa_runtime::TargetFeatures::from_names(["demo16.other"]).unwrap()
    ));
    let mut layout = host.layout().clone();
    layout.pointer_layout.insert(0, (2, 1));
    let target = forge_isa_runtime::TargetSpec::new(
        machine.isa_info().name().into(),
        None,
        layout,
        vec![16],
        Default::default(),
    )
    .unwrap();
    assert_eq!(host.supports(&target), usize::BITS == 16);
}
