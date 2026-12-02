//! 只计生产调用和类型引用，声明、注释与字符串不会满足计划消费契约。
use syn::visit::Visit;

#[derive(Default)]
pub struct Usage {
    pub engine: bool,
    pub classifier: bool,
    pub edges: bool,
}
impl<'ast> Visit<'ast> for Usage {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = &*call.func {
            let mut parts = path.path.segments.iter().rev();
            if let Some(last) = parts.next() {
                self.engine |=
                    last.ident == "plan_for_shapes" || last.ident == "plan_for_signature";
                self.classifier |= last.ident == "new"
                    && parts.next().is_some_and(|part| part.ident == "Classifier");
            }
        }
        syn::visit::visit_expr_call(self, call);
    }
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        self.edges |= ty
            .path
            .segments
            .last()
            .is_some_and(|part| part.ident == "AbiEdges");
        syn::visit::visit_type_path(self, ty);
    }
}

pub fn scan(file: &syn::File) -> Usage {
    let mut usage = Usage::default();
    usage.visit_file(file);
    usage
}
