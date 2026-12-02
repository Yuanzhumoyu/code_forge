//! 目标描述按字段传输，不能用带隐式默认值的布局文本解析重建。
use super::codec::{Reader, Writer};
use crate::TargetSpec;
use forge_ir::ir::data_layout::Mangling;
use forge_ir::{DataLayout, Endianness, TargetTriple};
use std::collections::HashMap;

pub(super) fn encode(w: &mut Writer, target: &TargetSpec) -> Result<(), String> {
    w.text(target.isa())?;
    w.u32(u32::from(target.triple().is_some()));
    if let Some(triple) = target.triple() {
        // 分量分别编码，保留空分量和环境中的连字符；不重新猜测或规范化。
        w.text(triple.arch.as_str())?;
        w.text(triple.vendor.as_str())?;
        w.text(triple.os.as_str())?;
        w.text(triple.environment.as_str())?;
    }
    let layout = target.data_layout();
    w.u32(match layout.endianness {
        Endianness::Little => 0,
        Endianness::Big => 1,
    });
    w.u32(match layout.mangling {
        Mangling::Elf => 0,
        Mangling::MachO => 1,
        Mangling::WindowsCoff => 2,
    });
    let mut pointers: Vec<_> = layout.pointer_layout.iter().collect();
    pointers.sort_by_key(|(space, _)| **space);
    w.count(pointers.len())?;
    for (&space, &(size, align)) in pointers {
        w.u32(space);
        w.u32(size);
        w.u32(align);
    }
    for entries in [
        layout
            .integer_alignments
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect::<Vec<_>>(),
        layout
            .float_alignments
            .iter()
            .map(|(&k, &v)| (u32::from(k), v))
            .collect(),
        layout
            .vector_alignments
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect(),
    ] {
        let mut entries = entries;
        entries.sort_unstable();
        w.count(entries.len())?;
        for (bits, align) in entries {
            w.u32(bits);
            w.u32(align);
        }
    }
    w.u32(layout.aggregate_align);
    w.count(layout.native_integer_widths.len())?;
    for &bits in &layout.native_integer_widths {
        w.u32(bits);
    }
    w.u32(layout.stack_align);
    w.count(target.int_widths().len())?;
    for &bits in target.int_widths() {
        w.u32(u32::from(bits));
    }
    w.count(target.features().names().len())?;
    for name in target.features().names() {
        w.text(name)?;
    }
    w.u32(target.relocation_model() as u32);
    super::object_target::encode(w, target.object_target())?;
    Ok(())
}

fn present(r: &mut Reader<'_>) -> Result<bool, String> {
    match r.u32()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("invalid target presence flag".into()),
    }
}

fn alignments(r: &mut Reader<'_>) -> Result<HashMap<u32, u32>, String> {
    let count = r.count(8)?;
    let mut entries = HashMap::with_capacity(count);
    for _ in 0..count {
        let key = r.u32()?;
        if entries.insert(key, r.u32()?).is_some() {
            return Err("duplicate target alignment".into());
        }
    }
    Ok(entries)
}

pub(super) fn decode(r: &mut Reader<'_>) -> Result<TargetSpec, String> {
    let isa = r.text()?;
    let triple = if present(r)? {
        Some(TargetTriple {
            arch: r.text()?.into(),
            vendor: r.text()?.into(),
            os: r.text()?.into(),
            environment: r.text()?.into(),
        })
    } else {
        None
    };
    let endianness = match r.u32()? {
        0 => Endianness::Little,
        1 => Endianness::Big,
        _ => return Err("invalid target endianness".into()),
    };
    let mangling = match r.u32()? {
        0 => Mangling::Elf,
        1 => Mangling::MachO,
        2 => Mangling::WindowsCoff,
        _ => return Err("invalid target mangling".into()),
    };
    let count = r.count(12)?;
    let mut pointer_layout = HashMap::with_capacity(count);
    for _ in 0..count {
        let space = r.u32()?;
        if pointer_layout.insert(space, (r.u32()?, r.u32()?)).is_some() {
            return Err("duplicate target address space".into());
        }
    }
    let integer_alignments = alignments(r)?;
    let float_alignments = alignments(r)?
        .into_iter()
        .map(|(bits, align)| {
            Ok((
                u16::try_from(bits).map_err(|_| "target float width overflow")?,
                align,
            ))
        })
        .collect::<Result<_, String>>()?;
    let vector_alignments = alignments(r)?;
    let aggregate_align = r.u32()?;
    let count = r.count(4)?;
    let native_integer_widths = (0..count).map(|_| r.u32()).collect::<Result<_, _>>()?;
    let stack_align = r.u32()?;
    let count = r.count(4)?;
    let int_widths = (0..count)
        .map(|_| u16::try_from(r.u32()?).map_err(|_| "target computation width overflow".into()))
        .collect::<Result<_, String>>()?;
    let count = r.count(4)?;
    let mut features = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.text()?;
        if features.last().is_some_and(|previous| previous >= &name) {
            return Err("target features must be sorted and unique".into());
        }
        features.push(name);
    }
    let relocation_model =
        crate::RelocationModel::from_tag(r.u32()?).ok_or("invalid target relocation model")?;
    let object = super::object_target::decode(r)?;
    TargetSpec::new(
        isa,
        triple,
        DataLayout {
            endianness,
            mangling,
            pointer_layout,
            integer_alignments,
            float_alignments,
            vector_alignments,
            aggregate_align,
            native_integer_widths,
            stack_align,
        },
        int_widths,
        crate::TargetFeatures::from_names(features)?,
    )
    .and_then(|target| {
        target
            .with_relocation_model(relocation_model)
            .with_object_target(object)
    })
    .map_err(|e| e.to_string())
}
