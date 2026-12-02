//! 观察真实编译字段的实例编码器，不用人工重定位代替编译器输出。
use code_forge::backend::{CompiledArtifact, RelocationCapability};
use code_forge::prelude::{Endianness, IrError};
use code_forge::{RelocKind, RelocPatcher};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct ObservedPatcher {
    calls: Arc<AtomicUsize>,
    inner: Option<Arc<dyn RelocPatcher>>,
}

impl RelocPatcher for ObservedPatcher {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        name: &str,
        value: i128,
        endian: Endianness,
    ) -> Result<(), IrError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(inner) = &self.inner {
            inner.encode(field, kind, name, value, endian)
        } else {
            code_forge::forge_isa_runtime::relocation::write_integer(
                field,
                value,
                kind.is_relative(),
                endian,
            )
        }
    }
}

pub fn observe(artifact: &mut CompiledArtifact) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let inner = match &artifact.relocations {
        RelocationCapability::Backend(p) => Some(p.clone()),
        RelocationCapability::Integer => None,
        RelocationCapability::Unavailable => panic!("compiler must deliver its encoder"),
    };
    artifact.relocations = RelocationCapability::Backend(Arc::new(ObservedPatcher {
        calls: calls.clone(),
        inner,
    }));
    calls
}
