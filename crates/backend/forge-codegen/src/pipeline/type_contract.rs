//! 函数与数据链接共用的结构类型快照。类型编号和命名属于模块，不能作为链接身份。
use forge_ir::ir::type_layout::TypeLayout;
use forge_ir::ir::types::{FloatFmt, TypeEntry};
use forge_ir::{IrError, TypeId, TypeStore};
mod wire;
pub(crate) use wire::{decode_float, encode_float};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TypeContract {
    kind: Kind,
    // 包含访问大小、分配步长、对齐和字段偏移；未使用的布局条目不参与比较。
    pub(crate) layout: Option<TypeLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Void,
    Int(u32),
    Float(FloatFmt),
    Pointer(u32),
    Vector(Box<TypeContract>, u32),
    ScalableVector(Box<TypeContract>, u32),
    Array(Box<TypeContract>, u64),
    Struct(Vec<TypeContract>, bool),
    Function(Vec<TypeContract>, Vec<TypeContract>, bool),
}

impl TypeContract {
    /// 将结构契约投到另一份类型库，重新核对布局；不复用模块局部编号。
    pub(crate) fn materialize(&self, store: &mut TypeStore) -> Result<TypeId, IrError> {
        let ty = match &self.kind {
            Kind::Void => TypeId::VOID,
            Kind::Int(bits) => store.int_ty(*bits),
            Kind::Float(fmt) => store.float_ty_fmt(*fmt),
            Kind::Pointer(space) => store.pointer_ty(*space),
            Kind::Vector(elem, len) => {
                let elem = elem.materialize(store)?;
                store.vector_ty(elem, *len)
            }
            Kind::ScalableVector(elem, len) => {
                let elem = elem.materialize(store)?;
                store.scalable_vector_ty(elem, *len)
            }
            Kind::Array(elem, len) => {
                let elem = elem.materialize(store)?;
                store.array_ty(elem, *len)
            }
            Kind::Struct(fields, packed) => {
                let fields = fields
                    .iter()
                    .map(|f| f.materialize(store))
                    .collect::<Result<_, _>>()?;
                store.struct_anon(fields, *packed)
            }
            Kind::Function(..) => {
                return Err(IrError::Semantic(
                    "function value declaration materialization".into(),
                ));
            }
        };
        if Self::read(store, ty, 0)? != *self {
            return Err(IrError::Semantic(
                "declaration type layout differs from compiled contract".into(),
            ));
        }
        Ok(ty)
    }

    pub(crate) fn read(store: &TypeStore, ty: TypeId, depth: usize) -> Result<Self, IrError> {
        if depth >= 256 {
            return Err(IrError::Semantic(
                "link contract type nesting exceeds 256".into(),
            ));
        }
        if ty == TypeId::VOID {
            return Ok(Self {
                kind: Kind::Void,
                layout: None,
            });
        }
        let child = |ty| Self::read(store, ty, depth + 1);
        let kind = match store.entry_opt(ty) {
            Some(TypeEntry::Int { bits }) => Kind::Int(*bits),
            Some(TypeEntry::Float { fmt }) => Kind::Float(*fmt),
            Some(TypeEntry::Pointer { addr_space }) => Kind::Pointer(*addr_space),
            Some(TypeEntry::Vector { elem, len }) => Kind::Vector(Box::new(child(*elem)?), *len),
            Some(TypeEntry::ScalableVector { elem, min_len }) => {
                Kind::ScalableVector(Box::new(child(*elem)?), *min_len)
            }
            Some(TypeEntry::Array { elem, len }) => Kind::Array(Box::new(child(*elem)?), *len),
            Some(TypeEntry::Struct {
                fields, is_packed, ..
            }) => Kind::Struct(
                fields
                    .iter()
                    .map(|f| child(f.ty))
                    .collect::<Result<_, _>>()?,
                *is_packed,
            ),
            Some(TypeEntry::Function {
                params,
                rets,
                is_vararg,
            }) => Kind::Function(
                params.iter().map(|&t| child(t)).collect::<Result<_, _>>()?,
                rets.iter().map(|&t| child(t)).collect::<Result<_, _>>()?,
                *is_vararg,
            ),
            _ => {
                return Err(IrError::Semantic(format!(
                    "unrepresentable link contract type {ty}"
                )));
            }
        };
        Ok(Self {
            kind,
            layout: Some(store.layout(ty)?),
        })
    }
}
