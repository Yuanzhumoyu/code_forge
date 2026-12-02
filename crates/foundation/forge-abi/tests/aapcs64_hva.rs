//! 对照独立 AAPCS64 调用方的寄存器序列，不从分类器自身生成期望值。
mod common;
use common::{arm64_with_fpr, f64_, i64_};
use forge_abi::ty::FloatFmt;
use forge_abi::{
    AbiPlan, ArgLoc, Carrier, Elem, Placement, RegisterPart, RetLoc, Signature, TyField, TyView,
};

fn v(lanes: u32, bytes: u32) -> TyView {
    TyView::vector(Elem::Int { bits: bytes * 8 }, lanes, bytes)
}
fn pair() -> TyView {
    TyView::agg(16, vec![v(4, 4), v(4, 4)])
}
fn different_lanes() -> TyView {
    TyView::agg(
        16,
        vec![
            v(4, 4),
            TyView::vector(
                Elem::Float {
                    format: FloatFmt::F64,
                },
                2,
                8,
            ),
        ],
    )
}
fn nested() -> TyView {
    TyView::agg(
        8,
        vec![
            TyView::agg(8, vec![v(2, 4); 2]),
            TyView::agg(8, vec![v(4, 2); 2]),
        ],
    )
}
fn plan(sig: Signature) -> AbiPlan {
    // 使用发行规则和绑定。合成目标只供应寄存器，不替代后端执行证据。
    forge_abi::builtin::registry()
        .unwrap()
        .plan(&arm64_with_fpr(), "aapcs64", &sig)
        .unwrap()
}
fn arg(plan: &AbiPlan, index: usize) -> &ArgLoc {
    plan.args
        .iter()
        .find(|arg| arg.index == Some(index))
        .unwrap()
}
fn values(value: TyView) -> Signature {
    Signature::new(vec![("value".into(), value.clone())], Some(value))
}
fn pieces(count: u32, width: u32) -> Vec<RegisterPart> {
    (0..count)
        .map(|i| RegisterPart {
            offset: i * width,
            size: width,
            carrier: Carrier::Vector { bits: width * 8 },
        })
        .collect()
}
fn args(value: TyView, width: u32, expected: &[&str]) {
    let p = plan(values(value));
    let a = arg(&p, 0);
    assert_eq!(
        a.place
            .reg_refs()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        expected,
        "参数落点 {:?}",
        a.place
    );
    assert_eq!(a.parts, pieces(expected.len() as u32, width));
}
fn result(value: TyView, width: u32, expected: &[&str]) {
    let p = plan(values(value));
    assert_eq!(
        p.ret
            .reg_refs()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        expected,
        "返回落点 {:?}",
        p.ret
    );
    assert_eq!(p.ret_parts, vec![pieces(expected.len() as u32, width)]);
}
#[test]
fn pair_argument() {
    args(pair(), 16, &["Q0", "Q1"]);
}
#[test]
fn pair_return() {
    result(pair(), 16, &["Q0", "Q1"]);
}
#[test]
fn mixed_lanes_same_object_width() {
    args(different_lanes(), 16, &["Q0", "Q1"]);
    result(different_lanes(), 16, &["Q0", "Q1"]);
}
#[test]
fn nested_four_members() {
    args(nested(), 8, &["Q0", "Q1", "Q2", "Q3"]);
    result(nested(), 8, &["Q0", "Q1", "Q2", "Q3"]);
}
fn crowded(prefix: usize) -> AbiPlan {
    let mut args: Vec<_> = (0..prefix).map(|i| (format!("f{i}"), f64_())).collect();
    args.extend([
        ("pair".into(), pair()),
        ("tail_fp".into(), f64_()),
        ("tail_gp".into(), i64_()),
    ]);
    plan(Signature::new(args, None))
}
#[test]
fn exact_fit_uses_last_two_vector_registers() {
    let p = crowded(6);
    let a = arg(&p, 6);
    assert_eq!(
        a.place
            .reg_refs()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["Q6", "Q7"],
        "参数落点 {:?}",
        a.place
    );
    assert!(matches!(
        arg(&p, 7).place,
        Placement::Stack { offset: 0, .. }
    ));
    assert_eq!(arg(&p, 8).place.as_reg().unwrap().name, "X0");
}
#[test]
fn insufficient_fp_passes_whole_object_and_exhausts_only_fp() {
    let p = crowded(7);
    let a = arg(&p, 7);
    assert!(
        matches!(
            a.place,
            Placement::StackByVal {
                offset: 0,
                size: 32,
                ..
            }
        ),
        "参数落点 {:?}",
        a.place
    );
    assert!(matches!(
        arg(&p, 8).place,
        Placement::Stack { offset: 32, .. }
    ));
    assert_eq!(arg(&p, 9).place.as_reg().unwrap().name, "X0");
}
#[test]
fn nonhomogeneous_and_oversized_stay_indirect() {
    // 五成员、不同叶宽、等宽但非向量、内部或尾部填充以及不透明对象均不能冒充 HVA。
    for t in [
        TyView::agg(16, vec![v(4, 4); 5]),
        TyView::agg(16, vec![v(4, 4), v(2, 4)]),
        TyView::agg(16, vec![v(4, 4), i64_(), i64_()]),
        TyView::aggregate(
            48,
            16,
            vec![TyField::new(0, v(4, 4)), TyField::new(32, v(4, 4))],
        ),
        TyView::aggregate(
            48,
            16,
            vec![TyField::new(0, v(4, 4)), TyField::new(16, v(4, 4))],
        ),
        TyView::aggregate(32, 16, vec![]),
    ] {
        let p = plan(values(t));
        assert!(matches!(arg(&p, 0).place, Placement::Indirect { .. }));
        assert!(matches!(p.ret, RetLoc::Indirect { .. }));
    }
}
