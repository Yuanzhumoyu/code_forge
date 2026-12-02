//! 从单态化 MIR 的参数与结果采集源码签名，不借用 ABI 展开后的槽序。
use super::{Declaration, ForgeError, mir, ty};
use crate::dwarf::collection::{FunctionSignature, TypeCollection};
use rustc_middle::ty::{Instance, Ty, TyCtxt, layout::FnAbiOf};
use std::collections::HashMap;

pub(super) struct DraftSignature {
    output: Option<usize>,
    inputs: Vec<usize>,
    variadic: bool,
}

impl DraftSignature {
    pub fn resolve(self, collection: &TypeCollection) -> Result<FunctionSignature, ForgeError> {
        let get = |root: usize| {
            collection.roots.get(root).copied().ok_or_else(|| {
                ForgeError::Message("debug signature root is outside its collection".into())
            })
        };
        Ok(FunctionSignature {
            output: self.output.map(get).transpose()?,
            inputs: self.inputs.into_iter().map(get).collect::<Result<_, _>>()?,
            variadic: self.variadic,
        })
    }
}

pub(super) struct InlineDraft {
    pub symbol: String,
    pub name: String,
    pub declaration: Declaration,
    pub signature: DraftSignature,
}

pub(super) struct TypeRoots<'a, 'tcx> {
    types: &'a mut Vec<Ty<'tcx>>,
    ids: HashMap<Ty<'tcx>, usize>,
}

impl<'a, 'tcx> TypeRoots<'a, 'tcx> {
    pub fn new(types: &'a mut Vec<Ty<'tcx>>) -> Self {
        let ids = types
            .iter()
            .copied()
            .enumerate()
            .map(|(root, ty)| (ty, root))
            .collect();
        Self { types, ids }
    }

    fn intern(&mut self, ty: Ty<'tcx>) -> usize {
        *self.ids.entry(ty).or_insert_with(|| {
            let root = self.types.len();
            self.types.push(ty);
            root
        })
    }

    fn signature(
        &mut self,
        output: Ty<'tcx>,
        inputs: impl Iterator<Item = Ty<'tcx>>,
        variadic: bool,
    ) -> DraftSignature {
        // 仅源码单元返回表示 void；ABI 忽略的非单元零大小返回仍保留类型。
        let output = if matches!(output.kind(), ty::Tuple(fields) if fields.is_empty()) {
            None
        } else {
            Some(self.intern(output))
        };
        DraftSignature {
            output,
            inputs: inputs.map(|ty| self.intern(ty)).collect(),
            variadic,
        }
    }

    pub fn body_signature(
        &mut self,
        body: &mir::Body<'tcx>,
        variadic: bool,
    ) -> Result<DraftSignature, ForgeError> {
        // MIR 的变参尾部是 VaList 局部变量，不属于源码固定参数。
        let count = body
            .arg_count
            .checked_sub(usize::from(variadic))
            .ok_or_else(|| {
                ForgeError::Message("variadic debug MIR lacks its VaList local".into())
            })?;
        Ok(self.signature(
            body.return_ty(),
            body.args_iter()
                .take(count)
                .map(|local| body.local_decls[local].ty),
            variadic,
        ))
    }

    pub fn instance_signature(
        &mut self,
        tcx: TyCtxt<'tcx>,
        instance: Instance<'tcx>,
    ) -> Result<DraftSignature, ForgeError> {
        let abi = crate::abi::MonoLayoutCx(tcx)
            .fn_abi_of_instance(instance, ty::List::empty())
            .map_err(|error| ForgeError::Message(format!("inline debug FnAbi: {error:?}")))?;
        let body = tcx.instance_mir(instance.def);
        let normalize = |ty| {
            instance.instantiate_mir_and_normalize_erasing_regions(
                tcx,
                ty::TypingEnv::fully_monomorphized(),
                ty::EarlyBinder::bind(tcx, ty),
            )
        };
        let count = body
            .arg_count
            .checked_sub(usize::from(abi.c_variadic))
            .ok_or_else(|| {
                ForgeError::Message("variadic inline MIR lacks its VaList local".into())
            })?;
        Ok(self.signature(
            normalize(body.return_ty()),
            body.args_iter()
                .take(count)
                .map(|local| normalize(body.local_decls[local].ty)),
            abi.c_variadic,
        ))
    }
}
