//! 直接输入未做 FnAbi 投影的源对象。Clang 独立分类，分别观察实参与返回的完整对象表示。
use super::*;

pub(super) fn cases(triple: &str, observe: HvaObserver) -> Vec<CaseResult> {
    let mut cases = Vec::new();
    for (shape, ty) in [
        ("Pair", "{ <4 x i32>, <4 x i32> }"),
        ("DifferentLanes", "{ <4 x i32>, <4 x float> }"),
        ("NestedFour", "{ { [2 x <2 x i32>] }, [2 x <4 x i16>] }"),
    ] {
        for (level, options) in [
            ("O0", CompileOptions::off()),
            ("O2", CompileOptions::speed(OptimizationLevel::O2)),
        ] {
            for receiver in [true, false] {
                let side = if receiver {
                    "clang_to_forge"
                } else {
                    "forge_to_clang"
                };
                let name = format!("{level}-{shape}-{side}");
                cases.push(CaseResult::observe(name.clone(), || {
                    let source = if receiver {
                        format!("define aapcs64 {ty} @forge({ty} %arg, ptr %seen, ptr %reply) {{ entry: store {ty} %arg, ptr %seen %r = load {ty}, ptr %reply ret {ty} %r }}")
                    } else {
                        format!("declare aapcs64 {ty} @native({ty}, ptr, ptr) define aapcs64 void @forge(ptr %input, ptr %seen, ptr %reply, ptr %out) {{ entry: %a = load {ty}, ptr %input %r = call aapcs64 {ty} @native({ty} %a, ptr %seen, ptr %reply) store {ty} %r, ptr %out ret void }}")
                    };
                    let mut module = forge_ir_llvm_parser::parse_module(&source).unwrap();
                    let external = module.find_function("native");
                    assert_eq!(external.is_some(), !receiver);
                    let shape_flag = format!("-DSHAPE={shape}");
                    let mut flags = vec![shape_flag.as_str()];
                    if receiver { flags.push("-DFORGE_RECEIVES"); }
                    let (function, image) = llvm_c_abi::build(
                        &format!("hva-{name}"), triple, ("native.c", include_str!("../fixtures/aapcs64-hva.c")), &flags,
                        |target, layout| {
                            module.set_data_layout(layout);
                            CompileSession::for_module(arm64::TargetMachine::new(), &module).unwrap()
                                .with_options(options.clone().with_object_target(Some(Arc::new(target))))
                                .compile_module(&module).unwrap()
                        },
                    );
                    assert_external_dependencies(&function, external);
                    observe(&name, &function, image)
                }));
            }
        }
    }
    cases
}

#[test]
fn clang_aapcs64_hva() {
    let cases = cases("aarch64-none-elf", execute_hva);
    let report = MatrixReport::new("clang_aapcs64_hva", cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 12, "{report:?}");
}
