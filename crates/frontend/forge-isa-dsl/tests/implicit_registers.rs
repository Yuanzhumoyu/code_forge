//! 外部谱隐式写可引用任意声明组，不要求给核心补浮点／掩码寄存器名单。
use forge_isa_dsl::expand_str;
use std::path::Path;

#[test]
fn implicit_writes_resolve_all_declared_register_classes() {
    let base = include_str!("../../../backend/forge-codegen/tests/isa/cfi32.toml");
    // 原夹具的 reg 是内联表，不能另开 [reg.*] 扩展；新组在同一声明中加入。
    let spec = base.replace(
        "reg = { gpr32",
        "reg = { fpr32 = { names = [\"F0\"] }, kreg8 = { names = [\"K0\"] }, gpr32",
    );
    assert_ne!(spec, base);
    let declaration = "implicit_regs = [\"A0\", \"F0\", \"K0\"]";
    let spec = spec.replace("[inst.RET]", &format!("[inst.RET]\n{declaration}"));
    let generated = expand_str(&spec, "probe", Path::new("implicit.toml")).unwrap();
    syn::parse2::<syn::File>(generated.clone()).expect("生成物必须是合法 Rust");
    let text: String = generated
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    // 三个文件的物理号均为 0，仍须保留各自的类；只成功解析不能证明约束已发射。
    for class in ["GPR(32u16)", "FPR(32u16)", "KReg(8u16)"] {
        let expected = format!("RegClobber::all(0u32,__RC::{class})");
        assert!(text.contains(&expected), "未发射隐式写：{expected}");
    }
    let invalid = spec.replace(declaration, "implicit_regs = [\"missing\"]");
    assert_ne!(invalid, spec);
    let error = expand_str(&invalid, "probe", Path::new("implicit.toml")).unwrap_err();
    assert!(
        error.contains("implicit_regs") && error.contains("\"missing\""),
        "{error}"
    );
}

#[test]
fn narrow_float_file_does_not_gain_a_wider_value_class() {
    let base = include_str!("../../../backend/forge-codegen/tests/isa/cfi32.toml");
    for bits in [8, 16, 32] {
        let spec = base.replace(
            "reg = { gpr32",
            &format!("reg = {{ fpr{bits} = {{ names = [\"F0\"] }}, gpr32"),
        );
        assert_ne!(spec, base);
        let generated = expand_str(&spec, "probe", Path::new("narrow_float.toml")).unwrap();
        let text: String = generated
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        // 值池与可分配类表须使用同一个已声明宽度；无 64 位组时不能造出 FPR64。
        assert!(text.contains(&format!("__VALUE_FPR_CLASS:__RC=__RC::FPR({bits}u16)")));
        assert!(!text.contains("__RC::FPR(64u16)"));
    }
}
