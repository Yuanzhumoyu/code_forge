//! 静态外部后端与插件共用响应核对；传输校验不能替代请求归属校验。
use super::FunctionRequest;
use crate::{CompileInput, CompiledArtifact};
use forge_abi_model::LinkRelocTable;
use forge_ir::IrError;

impl FunctionRequest<'_> {
    /// 在提取机器码或发布能力前核对完整响应，不能用请求数据覆盖错误响应。
    ///
    /// isa 来自选定实例，object_link 来自同一请求的 ABI 快照；批量编译可在分发
    /// 前捕获一次链接表，避免逐函数重查或合并目录。整数计算能力只由后端声明，
    /// 不从 ISA 名字、指针宽度或宿主推导。此校验不证明机器码实现了源程序语义。
    pub fn validate_artifact(
        &self,
        isa: &str,
        object_link: &LinkRelocTable,
        artifact: &CompiledArtifact,
    ) -> Result<(), IrError> {
        let function = self.function()?;
        let triple = match self.input {
            CompileInput::Function { target, .. } => target,
            CompileInput::Module { module, .. } => module.target_triple.as_ref(),
        };
        let target = &artifact.function.target;
        if target != &artifact.signature.target {
            return Err(IrError::Semantic(
                "compiled code and signature targets disagree".into(),
            ));
        }
        // 一次读取源类型库，后续源契约校验复用该快照；不能在持锁时再次借用。
        let store = function.types.borrow();
        if target.isa() != isa
            || target.triple() != triple
            || target.data_layout() != &store.data_layout
            || target.features() != self.options.target_features()
            || target.relocation_model() != self.options.relocation_model()
            || target.object_target() != self.options.object_target()
        {
            return Err(IrError::Semantic(
                "compiled target differs from requested target".into(),
            ));
        }
        artifact
            .signature
            .validate_source_with_store(function, &store)?;
        if artifact.object_link.as_ref() != object_link {
            return Err(IrError::Semantic(
                "compiled object link contract differs from requested contract".into(),
            ));
        }
        Ok(())
    }
}
