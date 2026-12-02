//! 谓词属性源的结构不变量（v18 S8b-1 + S8d）。
//!
//! S8b-1 把属性块从**每个 op 臂**里移出来（x86 曾 100 份逐字节相同的 2.5 KB）；
//! S8d 又把它从"每次 `lower_inst` 先把 9 个属性全算一遍 + `match name { "rd" => … }`
//! 字符串分派"改成**按需 + 无分派**：
//!
//! - `__AC` 缓存保存操作数和按需取值方法，整份生成物里**各只发射一次**；
//! - 谓词在使用点直接展开成 `__ac.<属性>(ctx)`——
//!   用不到的属性一次都不算（旧实现每次调用都把 9 个全算一遍）；
//! - `__attr` / `__attr_core` 这两个运行时名字分派闭包**彻底消失**。
//!
//! 另外钉住"不用 `{cc}` 的规则不发射 `let __cc: u8 = 0;`"（死代码）。

use forge_isa_dsl::PRED_ATTRS;
use forge_isa_dsl::{ExpandOptions, Parts, expand_file};
use quote::ToTokens;
use std::collections::BTreeMap;
use syn::visit::Visit;

const SPECS: [(&str, &str); 3] = [
    ("x86", "isa/x86.toml"),
    ("riscv64", "isa/riscv64.toml"),
    ("arm64", "isa/arm64.toml"),
];

#[derive(Default)]
struct InvocationCaches(BTreeMap<String, usize>);
impl<'ast> Visit<'ast> for InvocationCaches {
    fn visit_impl_item_fn(&mut self, method: &'ast syn::ImplItemFn) {
        let name = method.sig.ident.to_string();
        if matches!(
            name.as_str(),
            "lower_inst" | "has_declared_rule" | "select_rule"
        ) {
            let count = method
                .block
                .to_token_stream()
                .to_string()
                .matches("__AC :: new (op , args , results)")
                .count();
            assert!(self.0.insert(name, count).is_none());
        }
        syn::visit::visit_impl_item_fn(self, method);
    }
}

fn tm_text(path: &str) -> String {
    let opts = ExpandOptions {
        spec_tests: false,
        name: None,
        parts: Parts {
            encode: false,
            decode: false,
            asm: false,
            tm: true,
        },
        params: Default::default(),
        host_abi: None,
        default_abi_target: None,
        runtime_symbols: None,
    };
    expand_file(path, &opts)
        .unwrap_or_else(|e| panic!("展开 {path} 失败：{e}"))
        .to_string()
}

#[test]
fn predicate_attrs_are_lazy_and_emitted_once() {
    for (name, path) in SPECS {
        let text = tm_text(path);

        // ① 运行时名字分派必须彻底消失。检查完整标识符，避免把调用参数
        // 属性的 `__attrs` 误认为旧的 `__attr` 闭包。生成物里的这些名字均为 ASCII。
        for dead in ["__attr", "__attr_core"] {
            assert_eq!(
                text.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .filter(|ident| *ident == dead)
                    .count(),
                0,
                "{name}: 生成物里还有 `{dead}`——属性必须在生成期解析成具体助手调用，\
                 不能再走 `match name {{ … }}` 字符串分派"
            );
        }

        // ② 只定义一份类型与属性方法；查询／发射各一份调用缓存。
        // 裁决器复用调用方缓存，不能在同一次发射中再次计算相同属性。
        assert_eq!(text.matches("struct __AC <").count(), 1);
        let mut caches = InvocationCaches::default();
        caches.visit_file(&syn::parse_file(&text).unwrap());
        assert_eq!(
            caches.0,
            BTreeMap::from([
                ("lower_inst".into(), 1),
                ("has_declared_rule".into(), 1),
                ("select_rule".into(), 0),
            ]),
            "{name}"
        );
        for a in PRED_ATTRS {
            let f = format!("fn {a} (& mut self , ctx : ");
            assert_eq!(
                text.matches(&f).count(),
                1,
                "{name}: 属性方法 `{f} …` 应只发射一次"
            );
        }

        // ③ 谓词在使用点直接取属性方法（有 `when` 就必须是这样取的）。
        let calls = text.matches("__ac . ").count();
        assert!(
            calls > 0,
            "{name}: 生成物里没有任何 `__ac . <属性>` 调用——谓词是怎么取属性的？"
        );

        // ④ 不用 `{cc}` 的规则不许留 `let __cc: u8 = 0;` 死代码。
        let dead_cc = text.matches("let __cc : u8 = 0 ;").count();
        let real_cc = text.matches("let __cc : u8 = match").count();
        assert_eq!(
            dead_cc, 0,
            "{name}: 还有 {dead_cc} 处 `let __cc: u8 = 0;`（不用 `{{cc}}` 的规则不该有）；\
             真用 `{{cc}}` 的规则是 {real_cc} 处"
        );
    }
}
