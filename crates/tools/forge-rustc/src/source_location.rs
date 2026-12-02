//! 保留 rustc 的文件身份和行列；未知或合成 span 不继承上一语句的位置。
use crate::error::ForgeError;
use crate::prelude::*;

pub(crate) fn from_span(tcx: TyCtxt<'_>, span: rustc_span::Span) -> Option<SourceLocation> {
    if span.is_dummy() {
        return None;
    }
    let map = tcx.sess.source_map();
    map.lookup_line(span.lo()).ok()?;
    let loc = map.lookup_char_pos(span.lo());
    Some(SourceLocation {
        file: match &loc.file.name {
            rustc_span::FileName::Real(name) => {
                name.local_path().map(|p| p.display().to_string().into())
            }
            _ => None,
        },
        line: u32::try_from(loc.line).ok(),
        column: u32::try_from(loc.col.0 + 1).ok(),
        scope: None,
    })
}

/// Even a synthetic statement owns its lexical scope. Keep that identity while
/// leaving unavailable coordinates empty, rather than inheriting the last row.
pub(crate) fn from_source_info(
    tcx: TyCtxt<'_>,
    source: mir::SourceInfo,
) -> Result<SourceLocation, ForgeError> {
    let mut location = from_span(tcx, source.span).unwrap_or_default();
    location.scope = Some(u32::try_from(source.scope.index()).map_err(|_| {
        ForgeError::Message("MIR source scope exceeds the IR identity carrier".into())
    })?);
    Ok(location)
}
