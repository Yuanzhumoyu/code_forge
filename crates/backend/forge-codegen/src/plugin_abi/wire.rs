//! 元数据及完整函数产物的线格式；字段顺序变更必须提升协议版本。
use super::codec::{Reader, Writer};
use crate::machine::cfi::{CfiEntry, CfiOp, FunctionCfi};
use crate::{CompiledFunction, RelocKind, Relocation, SymbolRef};
use forge_ir::ImmStr;

/// 元数据只有宿主拥有的字符串；不借用插件内存。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginMetadata {
    pub name: String,
    pub isa: String,
    pub targets: Vec<String>,
    pub rules: String,
    pub binding: String,
}

pub fn encode_metadata(meta: &PluginMetadata) -> Result<Vec<u8>, String> {
    let mut w = Writer::new(b"FGMETA21");
    w.u32(u32::from(forge_ir::IR_FORMAT_VERSION));
    w.text(&meta.name)?;
    w.text(&meta.isa)?;
    w.count(meta.targets.len())?;
    for target in &meta.targets {
        w.text(target)?;
    }
    w.text(&meta.rules)?;
    w.text(&meta.binding)?;
    w.finish()
}

pub fn decode_metadata(bytes: &[u8]) -> Result<PluginMetadata, String> {
    let mut r = Reader::new(bytes, b"FGMETA21")?;
    if r.u32()? != u32::from(forge_ir::IR_FORMAT_VERSION) {
        return Err("插件 IR 格式版本不匹配".into());
    }
    let name = r.text()?;
    let isa = r.text()?;
    let count = r.count(4)?;
    let mut targets = Vec::with_capacity(count);
    for _ in 0..count {
        targets.push(r.text()?);
    }
    let rules = r.text()?;
    let binding = r.text()?;
    r.finish()?;
    if [&name, &isa].iter().any(|name| {
        name.is_empty() || name.trim() != name.as_str() || name.chars().any(char::is_control)
    }) {
        return Err("插件名称及 ISA 必须非空且不含首尾空白或控制字符".into());
    }
    if !binding.trim().is_empty() {
        let parsed =
            forge_abi::AbiBinding::from_toml(&binding).map_err(|e| format!("ABI 校验失败：{e}"))?;
        if parsed.isa != isa {
            return Err("插件 ABI binding 的 ISA 与元数据不匹配".into());
        }
    }
    Ok(PluginMetadata {
        name,
        isa,
        targets,
        rules,
        binding,
    })
}

/// 底层代码记录可供手写汇编与对象工具使用，不是 OP_COMPILE 的完整响应。
pub fn encode_code(cf: &CompiledFunction) -> Result<Vec<u8>, String> {
    validate(cf)?;
    let mut w = Writer::new(b"FGCODE21");
    w.u32(cf.alignment);
    w.blob(&cf.code)?;
    w.count(cf.relocations.len())?;
    for reloc in &cf.relocations {
        w.u64(reloc.offset as u64);
        let (tag, width, adjustment) = reloc.kind.wire_parts();
        w.u32(tag);
        w.u32(width);
        w.u32(i32::from(adjustment) as u32);
        w.u64(reloc.addend as u64);
        w.u32(match reloc.endian {
            forge_ir::Endianness::Little => 0,
            forge_ir::Endianness::Big => 1,
        });
        w.text(reloc.reloc.as_str())?;
        match &reloc.symbol {
            SymbolRef::Named(name) => {
                w.u32(0);
                w.text(name)?;
            }
            SymbolRef::Runtime(name) => {
                w.u32(4);
                w.text(name)?;
            }
            SymbolRef::Function(id) => {
                w.u32(1);
                w.u32(id.index());
            }
            SymbolRef::Global(id) => {
                w.u32(2);
                w.u32(id.index());
            }
            SymbolRef::CodeOffset(offset) => {
                w.u32(3);
                w.u64(*offset);
            }
        }
    }
    w.count(cf.line_entries.len())?;
    for (offset, location) in &cf.line_entries {
        w.u32(*offset);
        w.u32(u32::from(location.file.is_some()));
        if let Some(file) = &location.file {
            w.text(file.as_str())?;
        }
        for coordinate in [location.line, location.column, location.scope] {
            w.u32(u32::from(coordinate.is_some()));
            if let Some(n) = coordinate {
                w.u32(n);
            }
        }
    }
    w.u32(u32::from(cf.cfi.is_some()));
    if let Some(cfi) = &cf.cfi {
        let entry = &cfi.entry;
        w.u32(entry.stack_register);
        w.u32(u32::from(entry.frame_register.is_some()));
        if let Some(reg) = entry.frame_register {
            w.u32(reg);
        }
        w.u32(entry.return_register);
        w.u64(entry.cfa_offset as u64);
        w.u32(u32::from(entry.return_offset.is_some()));
        if let Some(offset) = entry.return_offset {
            w.u64(offset as u64);
        }
        w.u32(u32::from(entry.return_bytes));
        w.count(cfi.rows.len())?;
        for (offset, ops) in &cfi.rows {
            w.u32(*offset);
            w.count(ops.len())?;
            for op in ops {
                match op {
                    CfiOp::DefCfa { register, offset } => {
                        w.u32(0);
                        w.u32(*register);
                        w.u64(*offset as u64);
                    }
                    CfiOp::SaveReg {
                        register,
                        offset,
                        bytes,
                        register_bytes,
                    } => {
                        w.u32(1);
                        w.u32(*register);
                        w.u64(*offset as u64);
                        w.u32(u32::from(*bytes));
                        w.u32(u32::from(*register_bytes));
                    }
                    CfiOp::SameValue(reg) => {
                        w.u32(2);
                        w.u32(*reg);
                    }
                    CfiOp::RememberState => w.u32(3),
                    CfiOp::RestoreState => w.u32(4),
                    CfiOp::Undefined(reg) => {
                        w.u32(5);
                        w.u32(*reg);
                    }
                }
            }
        }
    }
    w.count(cf.stack_objects.len())?;
    for slot in &cf.stack_objects {
        w.u32(slot.id);
        w.u32(slot.offset as u32);
        w.u32(slot.align);
    }
    super::target::encode(&mut w, &cf.target)?;
    w.finish()
}

pub fn decode_code(bytes: &[u8]) -> Result<CompiledFunction, String> {
    let mut r = Reader::new(bytes, b"FGCODE21")?;
    let alignment = r.u32()?;
    let code = r.blob()?.to_vec();
    let count = r.count(44)?;
    let mut relocations = Vec::with_capacity(count);
    for _ in 0..count {
        let offset = r.size()?;
        let tag = r.u32()?;
        let width = r.u32()?;
        let adjustment =
            i8::try_from(r.u32()? as i32).map_err(|_| "插件相对重定位 adjustment 溢出")?;
        let kind = RelocKind::from_wire_parts(tag, width, adjustment).map_err(|e| e.to_string())?;
        let addend = r.u64()? as i64;
        let endian = match r.u32()? {
            0 => forge_ir::Endianness::Little,
            1 => forge_ir::Endianness::Big,
            _ => return Err("invalid relocation endianness".into()),
        };
        let reloc = ImmStr::from(r.text()?);
        let symbol = match r.u32()? {
            0 => SymbolRef::named(r.text()?),
            1 => SymbolRef::Function(forge_ir::FuncRef::new(r.u32()?)),
            2 => SymbolRef::Global(forge_ir::GlobalId::new(r.u32()?)),
            3 => SymbolRef::CodeOffset(r.u64()?),
            4 => SymbolRef::Runtime(r.text()?.into()),
            _ => return Err("unknown relocation symbol identity".into()),
        };
        relocations.push(Relocation {
            offset,
            kind,
            addend,
            endian,
            reloc,
            symbol,
        });
    }
    let count = r.count(20)?;
    let mut line_entries = Vec::with_capacity(count);
    for _ in 0..count {
        let offset = r.u32()?;
        let file = match r.u32()? {
            0 => None,
            1 => Some(ImmStr::from(r.text()?)),
            _ => return Err("invalid source file presence flag".into()),
        };
        let mut coordinate = || match r.u32()? {
            0 => Ok(None),
            1 => Ok(Some(r.u32()?)),
            _ => Err("invalid source coordinate presence flag".to_string()),
        };
        line_entries.push((
            offset,
            forge_ir::SourceLocation {
                file,
                line: coordinate()?,
                column: coordinate()?,
                scope: coordinate()?,
            },
        ));
    }
    let cfi = match r.u32()? {
        0 => None,
        1 => {
            let stack_register = r.u32()?;
            let frame_register = match r.u32()? {
                0 => None,
                1 => Some(r.u32()?),
                _ => return Err("invalid CFI frame register flag".into()),
            };
            let return_register = r.u32()?;
            let cfa_offset = r.u64()? as i64;
            let return_offset = match r.u32()? {
                0 => None,
                1 => Some(r.u64()? as i64),
                _ => return Err("invalid CFI return offset flag".into()),
            };
            let return_bytes = u16::try_from(r.u32()?).map_err(|_| "CFI width overflow")?;
            let entry = CfiEntry {
                stack_register,
                frame_register,
                return_register,
                cfa_offset,
                return_offset,
                return_bytes,
            };
            let count = r.count(8)?;
            let mut rows = Vec::with_capacity(count);
            for _ in 0..count {
                let offset = r.u32()?;
                let count = r.count(4)?;
                let mut ops = Vec::with_capacity(count);
                for _ in 0..count {
                    let tag = r.u32()?;
                    ops.push(match tag {
                        0 => CfiOp::DefCfa {
                            register: r.u32()?,
                            offset: r.u64()? as i64,
                        },
                        1 => CfiOp::SaveReg {
                            register: r.u32()?,
                            offset: r.u64()? as i64,
                            bytes: u16::try_from(r.u32()?).map_err(|_| "CFI width overflow")?,
                            register_bytes: u16::try_from(r.u32()?)
                                .map_err(|_| "CFI width overflow")?,
                        },
                        2 => CfiOp::SameValue(r.u32()?),
                        3 => CfiOp::RememberState,
                        4 => CfiOp::RestoreState,
                        5 => CfiOp::Undefined(r.u32()?),
                        _ => return Err("未知 CFI 操作".into()),
                    });
                }
                rows.push((offset, ops));
            }
            Some(FunctionCfi { entry, rows })
        }
        _ => return Err("未知 CFI 标志".into()),
    };
    let count = r.count(12)?;
    let mut stack_objects = Vec::with_capacity(count);
    for _ in 0..count {
        stack_objects.push(crate::StackObjectLocation {
            id: r.u32()?,
            offset: r.u32()? as i32,
            align: r.u32()?,
        });
    }
    let target = std::sync::Arc::new(super::target::decode(&mut r)?);
    r.finish()?;
    let result = CompiledFunction {
        target,
        alignment,
        code_size: code.len(),
        code,
        relocations,
        line_entries,
        cfi,
        stack_objects,
    };
    validate(&result)?;
    Ok(result)
}

fn validate(cf: &CompiledFunction) -> Result<(), String> {
    cf.validate_relocation_model()
        .map_err(|error| error.to_string())?;
    if cf.alignment == 0 {
        return Err("plugin code alignment must be nonzero".into());
    }
    let mut ids = std::collections::HashSet::new();
    for slot in &cf.stack_objects {
        if !slot.align.is_power_of_two() || !ids.insert(slot.id) {
            return Err("invalid or duplicate stack object location".into());
        }
    }
    if cf.code_size != cf.code.len() {
        return Err("插件代码长度不一致".into());
    }
    for reloc in &cf.relocations {
        reloc
            .symbol
            .code_address(0, cf.code.len())
            .map_err(|e| e.to_string())?;
        let width = reloc.kind.width_bytes() as usize;
        if width == 0
            || reloc
                .offset
                .checked_add(width)
                .is_none_or(|end| end > cf.code.len())
        {
            return Err("插件重定位超出代码范围".into());
        }
    }
    if cf
        .line_entries
        .iter()
        .any(|(offset, _)| *offset as usize > cf.code.len())
    {
        return Err("插件行号偏移越界".into());
    }
    if let Some(cfi) = &cf.cfi {
        cfi.validate(cf.code.len() as u64)?;
    }
    Ok(())
}
