//! 直接采集 monomorphized rustc Ty 和目标布局；仅显示时才格式化名称。
//! Ty 缓存和占位编号属于单次采集，返回快照不包含 rustc 借用。

mod carrier;
mod enumeration;
mod snapshot;
pub use snapshot::*;

use crate::prelude::{HashMap, Ty, TyCtxt, ty};
use rustc_middle::ty::layout::TyAndLayout;

/// 投影实际分配器使用的布局，包括标量对。
/// 存储几何布局独立于源码变量的值类型。
pub(crate) fn storage_layout(tcx: TyCtxt<'_>, layout: TyAndLayout<'_>) -> Layout {
    Layout {
        bytes: layout.size.bytes(),
        align: layout.align.bytes(),
        sized: !layout.is_unsized(),
        representation: carrier::representation(tcx, layout.backend_repr),
    }
}

pub(crate) struct Collector<'tcx> {
    tcx: TyCtxt<'tcx>,
    ids: HashMap<Ty<'tcx>, TypeId>,
    work: Vec<(TypeId, Ty<'tcx>)>,
    nodes: Vec<Option<TypeNode>>,
}

impl<'tcx> Collector<'tcx> {
    pub(crate) fn intern(&mut self, ty: Ty<'tcx>) -> Result<TypeId, String> {
        if let Some(id) = self.ids.get(&ty) {
            return Ok(*id);
        }
        let id = TypeId(
            u32::try_from(self.nodes.len()).map_err(|_| "debug collection ID capacity exceeded")?,
        );
        self.ids.insert(ty, id);
        self.nodes.push(None);
        self.work.push((id, ty));
        Ok(id)
    }

    pub(crate) fn layout(&self, ty: Ty<'tcx>) -> Result<TyAndLayout<'tcx>, String> {
        self.tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .map_err(|error| format!("debug target layout for {ty}: {error:?}"))
    }

    fn fields(
        &mut self,
        layout: TyAndLayout<'tcx>,
        names: Vec<String>,
    ) -> Result<Vec<Field>, String> {
        if names.len() != layout.fields.count() {
            return Err("debug field names and target layout differ".into());
        }
        let cx = crate::abi::MonoLayoutCx(self.tcx);
        names
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let ty = layout.field(&cx, index).ty;
                Ok(Field {
                    name,
                    ty: self.intern(ty)?,
                    offset: layout.fields.offset(index).bytes(),
                })
            })
            .collect()
    }

    fn aggregate(
        &mut self,
        layout: TyAndLayout<'tcx>,
        names: Vec<String>,
        union: bool,
        packed_align: Option<u64>,
    ) -> Result<Shape, String> {
        let fields = self.fields(layout, names)?;
        let tail_field = if layout.is_unsized() {
            Some(
                fields
                    .len()
                    .checked_sub(1)
                    .ok_or("unsized debug aggregate has no tail field")?,
            )
        } else {
            None
        };
        Ok(Shape::Aggregate {
            fields,
            union,
            packed_align,
            tail_field,
        })
    }

    fn node(&mut self, ty: Ty<'tcx>) -> Result<TypeNode, String> {
        let layout = self.layout(ty)?;
        let scalable = matches!(
            layout.backend_repr,
            rustc_abi::BackendRepr::SimdScalableVector { .. }
        );
        let shape = if scalable {
            Shape::Opaque {
                reason: "scalable vector requires a target runtime vscale location contract".into(),
            }
        } else {
            match ty.kind() {
                ty::TyKind::Bool => Shape::Scalar(ScalarKind::Boolean),
                ty::TyKind::Char => Shape::Scalar(ScalarKind::Character),
                ty::TyKind::Int(_) => Shape::Scalar(ScalarKind::Signed),
                ty::TyKind::Uint(_) => Shape::Scalar(ScalarKind::Unsigned),
                ty::TyKind::Float(_) => Shape::Scalar(ScalarKind::Float),
                ty::TyKind::Ref(_, pointee, mutability) => Shape::Pointer {
                    pointee: self.intern(*pointee)?,
                    reference: true,
                    mutable: mutability.is_mut(),
                },
                ty::TyKind::RawPtr(pointee, mutability) => Shape::Pointer {
                    pointee: self.intern(*pointee)?,
                    reference: false,
                    mutable: mutability.is_mut(),
                },
                ty::TyKind::FnDef(..) | ty::TyKind::FnPtr(..) => {
                    let signature = self.tcx.normalize_erasing_late_bound_regions(
                        ty::TypingEnv::fully_monomorphized(),
                        ty.fn_sig(self.tcx),
                    );
                    let output = match signature.output().kind() {
                        ty::TyKind::Tuple(fields) if fields.is_empty() => None,
                        _ => Some(self.intern(signature.output())?),
                    };
                    let inputs = signature
                        .inputs()
                        .iter()
                        .map(|input| self.intern(*input))
                        .collect::<Result<Vec<_>, _>>()?;
                    Shape::Function {
                        signature: FunctionSignature {
                            output,
                            inputs,
                            variadic: signature.c_variadic(),
                        },
                    }
                }
                ty::TyKind::Array(element, count) => Shape::Array {
                    element: self.intern(*element)?,
                    count: count
                        .try_to_target_usize(self.tcx)
                        .ok_or("debug array length is not a target constant")?,
                    stride: self.layout(*element)?.size.bytes(),
                },
                ty::TyKind::Slice(element) => Shape::Slice {
                    element: self.intern(*element)?,
                    stride: self.layout(*element)?.size.bytes(),
                },
                ty::TyKind::Str => Shape::String,
                ty::TyKind::Tuple(fields) => self.aggregate(
                    layout,
                    (0..fields.len())
                        .map(|index| format!("__{index}"))
                        .collect(),
                    false,
                    None,
                )?,
                ty::TyKind::Adt(adt, _) if adt.is_enum() => self.enumeration(ty, layout)?,
                ty::TyKind::Adt(adt, _) => {
                    let names = adt
                        .non_enum_variant()
                        .fields
                        .iter()
                        .enumerate()
                        .map(|(index, field)| {
                            // 与 rustc LLVM 元数据约定一致，调试器据此识别元组字段。
                            if adt.non_enum_variant().ctor_kind()
                                == Some(rustc_hir::def::CtorKind::Fn)
                            {
                                format!("__{index}")
                            } else {
                                field.name.to_string()
                            }
                        })
                        .collect();
                    self.aggregate(
                        layout,
                        names,
                        adt.is_union(),
                        adt.repr().pack.map(|align| align.bytes()),
                    )?
                }
                ty::TyKind::Dynamic(..) => Shape::Dynamic,
                ty::TyKind::Pat(base, _) => Shape::Pattern {
                    base: self.intern(*base)?,
                },
                ty::TyKind::Closure(..) | ty::TyKind::CoroutineClosure(..) => self.aggregate(
                    layout,
                    (0..layout.fields.count())
                        .map(|index| index.to_string())
                        .collect(),
                    false,
                    None,
                )?,
                _ => Shape::Opaque {
                    reason: "rustc shape has no structured debug mapping yet".into(),
                },
            }
        };
        // DWARF 中的 Rust 引用名描述值类型，省略已擦除区域的诊断文本。
        // 类型形状和身份仍只由 Ty 决定。
        let name = match ty.kind() {
            ty::TyKind::Ref(_, pointee, mutability) => format!(
                "&{}{pointee}",
                if mutability.is_mut() { "mut " } else { "" }
            ),
            ty::TyKind::RawPtr(pointee, mutability) => format!(
                "*{}{pointee}",
                if mutability.is_mut() {
                    "mut "
                } else {
                    "const "
                }
            ),
            _ => format!("{ty:?}"),
        };
        Ok(TypeNode {
            name,
            layout: Layout {
                bytes: layout.size.bytes(),
                align: layout.align.bytes(),
                sized: !layout.is_unsized() && !scalable,
                representation: carrier::representation(self.tcx, layout.backend_repr),
            },
            shape,
        })
    }
}

/// roots 的输出顺序与变量采集顺序一致；循环指针在解析字段前已有占位。
/// 只在全部类型定义和引用校验成功后发布整个 owned collection。
pub(crate) fn collect_types<'tcx>(
    tcx: TyCtxt<'tcx>,
    roots: &[Ty<'tcx>],
) -> Result<TypeCollection, String> {
    let mut collector = Collector {
        tcx,
        ids: HashMap::new(),
        work: Vec::new(),
        nodes: Vec::new(),
    };
    let roots = roots
        .iter()
        .map(|ty| collector.intern(*ty))
        .collect::<Result<Vec<_>, _>>()?;
    while let Some((id, ty)) = collector.work.pop() {
        let node = collector.node(ty)?;
        collector.nodes[id.0 as usize] = Some(node);
    }
    let nodes = collector
        .nodes
        .into_iter()
        .map(|node| node.ok_or("unfinished debug type collection".into()))
        .collect::<Result<Vec<_>, String>>()?;
    let collection = TypeCollection { roots, nodes };
    collection.validate()?;
    Ok(collection)
}
