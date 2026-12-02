use super::*;

fn callable(bytes: u64, representation: Representation, signature: FunctionSignature) -> TypeNode {
    TypeNode {
        name: "callable".into(),
        layout: Layout {
            bytes,
            align: 1,
            sized: true,
            representation,
        },
        shape: Shape::Function { signature },
    }
}

#[test]
fn callable_contract_validates_every_parameter_result_and_storage_carrier() {
    let signature = FunctionSignature {
        output: Some(TypeId(0)),
        inputs: vec![TypeId(0)],
        variadic: true,
    };
    let pointer = Representation::Scalar(Carrier {
        primitive: Primitive::Pointer { address_space: 17 },
        bytes: 3,
    });
    let mut collection = TypeCollection {
        roots: vec![TypeId(0)],
        nodes: vec![callable(3, pointer.clone(), signature.clone())],
    };
    collection.validate().unwrap();
    for invalid in [
        FunctionSignature {
            output: Some(TypeId(1)),
            ..signature.clone()
        },
        FunctionSignature {
            inputs: vec![TypeId(1)],
            ..signature.clone()
        },
    ] {
        collection.nodes[0] = callable(3, pointer.clone(), invalid);
        assert!(collection.validate().is_err());
    }
    collection.nodes[0] = callable(
        3,
        Representation::Scalar(Carrier {
            primitive: Primitive::Integer { signed: false },
            bytes: 3,
        }),
        signature,
    );
    assert!(collection.validate().is_err());
}

#[test]
fn zero_sized_items_and_recursive_code_pointers_are_valid_on_target_widths() {
    for bytes in [1, 3, 4, 8] {
        let mut collection = TypeCollection {
            roots: vec![TypeId(0)],
            nodes: vec![callable(
                bytes,
                Representation::Scalar(Carrier {
                    primitive: Primitive::Pointer { address_space: 31 },
                    bytes,
                }),
                FunctionSignature {
                    output: Some(TypeId(0)),
                    inputs: vec![TypeId(0)],
                    variadic: false,
                },
            )],
        };
        collection.validate().unwrap();
        collection.nodes.push(callable(
            0,
            Representation::Memory,
            FunctionSignature {
                output: None,
                inputs: vec![TypeId(0)],
                variadic: false,
            },
        ));
        collection.roots.push(TypeId(1));
        collection.validate().unwrap();
        collection.nodes[1].layout.bytes = 1;
        assert!(collection.validate().is_err());
    }
}
