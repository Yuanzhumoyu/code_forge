//! 守卫按语法项排除测试，不在首个测试声明处截断后续生产代码。
use std::path::Path;
use syn::{Attribute, Item};

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || attr.path().is_ident("cfg")
                && attr.parse_args::<syn::Meta>().is_ok_and(
                    |meta| matches!(meta, syn::Meta::Path(path) if path.is_ident("test")),
                )
    })
}

fn attributes(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

fn retain(items: &mut Vec<Item>) {
    items.retain(|item| !test_only(attributes(item)));
    for item in items {
        match item {
            Item::Mod(item) => {
                if let Some((_, items)) = &mut item.content {
                    retain(items);
                }
            }
            Item::Impl(item) => item.items.retain(|item| {
                !test_only(match item {
                    syn::ImplItem::Const(item) => &item.attrs,
                    syn::ImplItem::Fn(item) => &item.attrs,
                    syn::ImplItem::Type(item) => &item.attrs,
                    syn::ImplItem::Macro(item) => &item.attrs,
                    _ => &[],
                })
            }),
            Item::Trait(item) => item.items.retain(|item| {
                !test_only(match item {
                    syn::TraitItem::Const(item) => &item.attrs,
                    syn::TraitItem::Fn(item) => &item.attrs,
                    syn::TraitItem::Type(item) => &item.attrs,
                    syn::TraitItem::Macro(item) => &item.attrs,
                    _ => &[],
                })
            }),
            _ => {}
        }
    }
}

pub fn parse(source: &str) -> Result<syn::File, syn::Error> {
    let mut file = syn::parse_file(source)?;
    if test_only(&file.attrs) {
        file.items.clear();
    } else {
        retain(&mut file.items);
    }
    Ok(file)
}

pub fn read(path: &Path) -> Option<syn::File> {
    let stem = path.file_stem().expect("源码文件名").to_string_lossy();
    if stem == "tests"
        || stem.ends_with("_tests")
        || path.components().any(|part| part.as_os_str() == "tests")
    {
        return None;
    }
    let source = forge_test_model::filesystem::read_text(path);
    Some(parse(&source).unwrap_or_else(|error| panic!("解析源码 {} 失败：{error}", path.display())))
}
