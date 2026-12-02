//! 完整签名图与源码绑定独立验证，不通过名称猜测类型身份。
use super::*;
use crate::dwarf::collection::{Carrier, Layout, Primitive, Representation, ScalarKind};
use crate::dwarf::instances::{
    FunctionSources, SourceDescription, SourceValue, SourceVariable, StorageView,
};
use crate::dwarf::scopes::{Declaration, Scope, ScopeTree};
use crate::dwarf::values::ConstantValue;

fn scalar(name: &str, bytes: u64, signed: bool) -> TypeNode {
    TypeNode {
        name: name.into(),
        layout: Layout {
            bytes,
            align: 1,
            sized: true,
            representation: Representation::Scalar(Carrier {
                primitive: Primitive::Integer { signed },
                bytes,
            }),
        },
        shape: Shape::Scalar(if signed {
            ScalarKind::Signed
        } else {
            ScalarKind::Unsigned
        }),
    }
}

#[test]
fn signature_identity_remaps_recursive_types_and_ignores_unrelated_local_numbering() {
    let recursive = TypeNode {
        name: "callback".into(),
        layout: Layout {
            bytes: 3,
            align: 1,
            sized: true,
            representation: Representation::Scalar(Carrier {
                primitive: Primitive::Pointer { address_space: 5 },
                bytes: 3,
            }),
        },
        shape: Shape::Function {
            signature: FunctionSignature {
                output: Some(TypeId(1)),
                inputs: vec![TypeId(0)],
                variadic: false,
            },
        },
    };
    let original = TypeCollection {
        roots: vec![TypeId(0)],
        nodes: vec![recursive.clone(), scalar("same", 2, true)],
    };
    let mut shifted_recursive = recursive;
    shifted_recursive.shape = Shape::Function {
        signature: FunctionSignature {
            output: Some(TypeId(2)),
            inputs: vec![TypeId(1)],
            variadic: false,
        },
    };
    let shifted = TypeCollection {
        roots: vec![TypeId(1)],
        nodes: vec![
            scalar("unrelated", 1, false),
            shifted_recursive,
            scalar("same", 2, true),
        ],
    };
    original.validate().unwrap();
    shifted.validate().unwrap();
    let signature = FunctionSignature {
        output: Some(TypeId(1)),
        inputs: vec![TypeId(0)],
        variadic: true,
    };
    let shifted_signature = FunctionSignature {
        output: Some(TypeId(2)),
        inputs: vec![TypeId(1)],
        variadic: true,
    };
    let expected = SignatureIdentity::new(&original, &signature).unwrap();
    assert_eq!(
        expected,
        SignatureIdentity::new(&shifted, &shifted_signature).unwrap()
    );
    for changed in [
        FunctionSignature {
            variadic: false,
            ..shifted_signature.clone()
        },
        FunctionSignature {
            output: None,
            ..shifted_signature.clone()
        },
        FunctionSignature {
            inputs: vec![TypeId(1), TypeId(1)],
            ..shifted_signature.clone()
        },
    ] {
        assert_ne!(
            expected,
            SignatureIdentity::new(&shifted, &changed).unwrap()
        );
    }
    let mut changed = shifted;
    changed.nodes[2] = scalar("same", 2, false);
    assert_ne!(
        expected,
        SignatureIdentity::new(&changed, &shifted_signature).unwrap()
    );
}

#[test]
fn signatures_reject_foreign_ids_and_allow_type_only_functions_without_storage_roots() {
    let collection = TypeCollection {
        roots: vec![],
        nodes: vec![scalar("u32", 4, false)],
    };
    let signature = FunctionSignature {
        output: Some(TypeId(0)),
        inputs: vec![TypeId(0)],
        variadic: false,
    };
    let function = FunctionDebug::new(
        "empty_storage".into(),
        collection.clone(),
        vec![],
        signature.clone(),
    )
    .unwrap();
    let ty = function.owned_type(TypeId(0)).unwrap();
    assert!(function.owns(&ty));
    let other = FunctionDebug::new(
        "other".into(),
        collection.clone(),
        vec![],
        signature.clone(),
    )
    .unwrap();
    assert!(!other.owns(&ty));
    for invalid in [
        FunctionSignature {
            output: Some(TypeId(1)),
            ..signature.clone()
        },
        FunctionSignature {
            inputs: vec![TypeId(1)],
            ..signature
        },
    ] {
        assert!(FunctionDebug::new("bad".into(), collection.clone(), vec![], invalid).is_err());
    }
}

fn source(name: &str, argument: u16, root: usize) -> SourceVariable {
    SourceVariable {
        name: name.into(),
        argument_index: Some(argument),
        scope: 0,
        declaration: Declaration::default(),
        description: SourceDescription::Whole(SourceValue::Constant {
            root,
            value: ConstantValue::Immediate {
                bytes: vec![7; if root == 0 { 4 } else { 2 }],
                addresses: vec![],
            },
        }),
    }
}

#[test]
fn parameter_bindings_preserve_declared_order_missing_parameters_and_ambiguous_aliases() {
    let signature = FunctionSignature {
        output: None,
        inputs: vec![TypeId(0), TypeId(1), TypeId(0)],
        variadic: false,
    };
    let function = FunctionDebug::new(
        "bindings".into(),
        TypeCollection {
            roots: vec![TypeId(0), TypeId(1)],
            nodes: vec![scalar("u32", 4, false), scalar("i16", 2, true)],
        },
        vec![StorageView::Unavailable; 2],
        signature.clone(),
    )
    .unwrap();
    let sources = vec![source("third", 3, 0), source("first", 1, 0)];
    let publish = |function: FunctionDebug, variables| {
        function
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: ScopeTree::new(vec![Scope::root()], vec![]).unwrap(),
                variables,
                contracts: vec![],
            })
            .unwrap()
    };
    let function = publish(function, sources.clone());
    assert_eq!(
        bindings(&function, &signature, None).unwrap(),
        [Some(1), None, Some(0)]
    );
    let mut sources = sources;
    sources.push(source("alias", 1, 0));
    sources.push(source("wrong_type", 2, 0));
    let function = publish(function, sources);
    assert_eq!(
        bindings(&function, &signature, None).unwrap(),
        [None, None, Some(0)]
    );
}
