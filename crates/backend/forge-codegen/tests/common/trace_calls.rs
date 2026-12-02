//! 只识别开关查询与被循环体消费的 Trace 映射，不把提示或删除名称当有效开关。
use std::collections::BTreeSet;
use syn::visit::Visit;

fn literal(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Lit(expr) => match &expr.lit {
            syn::Lit::Str(value) => Some(value.value()),
            _ => None,
        },
        _ => None,
    }
}
fn named(expr: &syn::Expr, name: &syn::Ident) -> bool {
    matches!(expr, syn::Expr::Path(path) if path.path.is_ident(name))
}

#[derive(Default)]
struct Calls(BTreeSet<String>);
impl<'ast> Visit<'ast> for Calls {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = &*call.func
            && let Some(function) = path.path.segments.last()
            && let Some(value) = call.args.first().and_then(literal)
        {
            if function.ident == "trace_enabled" || function.ident == "trace" {
                self.0.insert(format!("FORGE_TRACE_{value}"));
            } else if ["knob", "var", "var_os"]
                .iter()
                .any(|name| function.ident == *name)
                && value.starts_with("FORGE_TRACE_")
            {
                self.0.insert(value);
            }
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
        // 外部入口用 (name, Trace::Variant) 映射，循环体读取 name 并追加 trace。
        // 只读旧名称并报错的 (old, new) 循环没有 Trace 值，不计入有效清单。
        if let syn::Pat::Tuple(pat) = &*expr.pat
            && pat.elems.len() == 2
            && let (syn::Pat::Ident(name), syn::Pat::Ident(trace)) = (&pat.elems[0], &pat.elems[1])
            && let syn::Expr::Array(array) = &*expr.expr
        {
            struct Consumer<'a> {
                name: &'a syn::Ident,
                trace: &'a syn::Ident,
                reads: bool,
                appends: bool,
            }
            impl<'ast> Visit<'ast> for Consumer<'_> {
                fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                    self.reads |= matches!(&*call.func, syn::Expr::Path(path) if path.path.is_ident("value"))
                        && call.args.first().is_some_and(|arg| named(arg, self.name));
                    syn::visit::visit_expr_call(self, call);
                }
                fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
                    self.appends |= call.method == "push"
                        && call.args.first().is_some_and(|arg| named(arg, self.trace));
                    syn::visit::visit_expr_method_call(self, call);
                }
            }
            let mut consumer = Consumer {
                name: &name.ident,
                trace: &trace.ident,
                reads: false,
                appends: false,
            };
            consumer.visit_block(&expr.body);
            if consumer.reads && consumer.appends {
                for entry in &array.elems {
                    if let syn::Expr::Tuple(pair) = entry
                        && pair.elems.len() == 2
                        && let Some(name) = literal(&pair.elems[0])
                        && let syn::Expr::Path(trace) = &pair.elems[1]
                        && trace
                            .path
                            .segments
                            .iter()
                            .rev()
                            .nth(1)
                            .is_some_and(|part| part.ident == "Trace")
                        && name.starts_with("FORGE_TRACE_")
                    {
                        self.0.insert(name);
                    }
                }
            }
        }
        syn::visit::visit_expr_for_loop(self, expr);
    }
}

pub fn names(file: &syn::File) -> BTreeSet<String> {
    let mut calls = Calls::default();
    calls.visit_file(file);
    calls.0
}
