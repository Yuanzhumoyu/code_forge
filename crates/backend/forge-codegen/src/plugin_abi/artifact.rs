//! 编译响应必须完整；旧机器码帧不再被 OP_COMPILE 消费者当作成功结果。
use super::{
    codec::{Reader, Writer},
    decode_code, decode_signature, encode_code, encode_signature,
};
use crate::CompiledArtifact;

const MAGIC: &[u8; 8] = b"FGART021";

pub fn encode_compiled(artifact: &CompiledArtifact) -> Result<Vec<u8>, String> {
    let CompiledArtifact {
        function,
        signature,
        object_link,
        // 能力不进入字节帧；解码结果明确标为未交付，不能补成通用编码。
        relocations: _,
        runtime: _,
        execution: _,
    } = artifact;
    if function.target != signature.target {
        return Err("artifact code and signature targets disagree".into());
    }
    let mut w = Writer::new(MAGIC);
    w.blob(&encode_code(function)?)?;
    w.blob(&encode_signature(signature)?)?;
    super::object_link::encode(&mut w, object_link)?;
    w.finish()
}
pub fn decode_compiled(bytes: &[u8]) -> Result<CompiledArtifact, String> {
    let mut r = Reader::new(bytes, MAGIC)?;
    let function = decode_code(r.blob()?)?;
    let signature = decode_signature(r.blob()?)?;
    let object_link = std::sync::Arc::new(super::object_link::decode(&mut r)?);
    r.finish()?;
    if function.target != signature.target {
        return Err("artifact code and signature targets disagree".into());
    }
    Ok(CompiledArtifact {
        function,
        signature,
        object_link,
        relocations: crate::RelocationCapability::Unavailable,
        runtime: crate::RuntimeCapability::default(),
        execution: crate::ExecutionResources::default(),
    })
}
