//! 环境准入独立于名称中出现的位宽，也不从指针布局推导系统。
use forge_isa_runtime::machine::{
    call_plan::{CallPlanError, CallRequest},
    host::{HostAbi, HostEnvironment},
};
use forge_isa_runtime::{
    TargetSpec,
    ir::{DataLayout, Endianness, TargetTriple},
};
use std::sync::Arc;

#[test]
fn explicit_environment_and_layout_are_independent_requirements() {
    let accepted = TargetTriple::parse("tiny-vendor-system-environment-revision");
    let expected = accepted.clone();
    let host = HostAbi::new(
        "external16",
        "custom-c",
        Arc::new(|_: &CallRequest| Err(CallPlanError::NoPlanner)),
        Default::default(),
        HostEnvironment::new(move |target| target == Some(&expected)),
    );
    for bytes in [1, 2, 3, 4, 8, 16, 32] {
        for endian in [Endianness::Little, Endianness::Big] {
            for triple in [
                None,
                Some(accepted.clone()),
                Some(TargetTriple::parse("tiny-vendor-system-foreign")),
            ] {
                let mut layout = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                layout.pointer_layout.insert(0, (bytes, 1));
                let target = TargetSpec::new(
                    "external16".into(),
                    triple.clone(),
                    layout,
                    vec![8, 24],
                    Default::default(),
                )
                .unwrap();
                assert_eq!(
                    host.supports(&target),
                    bytes * 8 == usize::BITS
                        && endian == host.layout().endianness
                        && triple.as_ref() == Some(&accepted)
                );
            }
        }
    }
}

#[test]
fn native_environment_preserves_absence_and_rejects_each_foreign_component() {
    let policy = HostEnvironment::native();
    let native = HostEnvironment::native_target();
    assert!(policy.supports(None));
    assert!(policy.supports(Some(&native)));
    for component in 0..4 {
        let mut other = native.clone();
        let field = match component {
            0 => &mut other.arch,
            1 => &mut other.vendor,
            2 => &mut other.os,
            _ => &mut other.environment,
        };
        *field = "foreign-component".into();
        assert!(!policy.supports(Some(&other)));
    }
}
