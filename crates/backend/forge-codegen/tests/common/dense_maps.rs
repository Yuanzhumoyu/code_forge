//! 按类型路径识别密集句柄键，覆盖限定名、跨行泛型和局部类型。
use syn::visit::Visit;

#[derive(Default)]
struct DenseMaps(Vec<String>);
impl<'ast> Visit<'ast> for DenseMaps {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if let Some(map) = ty.path.segments.last()
            && map.ident == "HashMap"
            && let syn::PathArguments::AngleBracketed(args) = &map.arguments
            && let Some(syn::GenericArgument::Type(syn::Type::Path(key))) = args.args.first()
            && let Some(key) = key.path.segments.last()
            && ["Value", "Inst", "Block"]
                .iter()
                .any(|name| key.ident == *name)
        {
            self.0.push(key.ident.to_string());
        }
        syn::visit::visit_type_path(self, ty);
    }
}

pub fn keys(file: &syn::File) -> Vec<String> {
    let mut maps = DenseMaps::default();
    maps.visit_file(file);
    maps.0
}
