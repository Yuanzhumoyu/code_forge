//! 旧解析器曾静默改变这些输入的布局。逐文件钉住拒绝原因，不能只降低语料数量。
pub const CASES: &[(&str, &str)] = &[
    // 返回向量中的全局地址不能编码成零常量；结构化向量地址重定位尚未建模。
    (
        "getelementptr_vec_ce.ll",
        "symbolic initializer requires a relocation-aware consumer",
    ),
    // target extension 类型在 IR 中尚为 opaque，不能凭空创建零字节全局对象。
    ("target-types.ll", "initializer requires a fixed-size type"),
    ("alignstack.ll", "invalid a spec"),
    ("anon-functions.ll", "invalid a spec"),
    ("bcwrap.ll", "invalid a spec"),
    ("unnamed.ll", "invalid a spec"),
    ("alloca-addrspace-elems.ll", "nonzero alloca address space"),
    (
        "datalayout-alloca-addrspace.ll",
        "nonzero alloca address space",
    ),
    (
        "datalayout-anypointersize.ll",
        "nonzero whole number of bytes",
    ),
    (
        "datalayout-program-addrspace.ll",
        "nonzero program address space",
    ),
    (
        "ifunc-program-addrspace.ll",
        "nonzero program address space",
    ),
    ("ptrtoaddr.ll", "invalid p spec"),
];

pub fn assert_rejected(name: &str, parsed: &Result<forge_ir::Module, forge_ir::IrError>) -> bool {
    let Some((_, reason)) = CASES.iter().find(|(case, _)| *case == name) else {
        return false;
    };
    let error = match parsed {
        Ok(_) => panic!("{name}: unsupported layout was silently accepted"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains(reason),
        "{name}: unexpected rejection: {error}"
    );
    true
}
