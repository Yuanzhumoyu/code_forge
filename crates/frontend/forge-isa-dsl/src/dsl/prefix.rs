//! 前缀表的唯一查询入口：字节归属、效果宽度和编码选择共用校验后的声明。
use super::model::{IsaModel, PrefixEffect, PrefixScanEntry};

impl PrefixScanEntry {
    pub(crate) fn bounds(&self) -> Result<(u8, u8), String> {
        match (self.byte, self.range.as_deref()) {
            (Some(byte), None) => u8::try_from(byte)
                .map(|b| (b, b))
                .map_err(|_| format!("prefix byte {byte} exceeds one byte")),
            (None, Some(range)) => {
                let (lo, hi, inclusive) = if let Some((lo, hi)) = range.split_once("..=") {
                    (lo, hi, true)
                } else if let Some((lo, hi)) = range.split_once("..") {
                    (lo, hi, false)
                } else {
                    return Err(format!("invalid prefix range {range:?}"));
                };
                let lo = super::shared::parse_u64(lo.trim());
                let hi = super::shared::parse_u64(hi.trim()).and_then(|hi| {
                    if inclusive {
                        Some(hi)
                    } else {
                        hi.checked_sub(1)
                    }
                });
                match lo.zip(hi) {
                    Some((lo, hi)) if lo <= hi && hi <= u64::from(u8::MAX) => {
                        Ok((lo as u8, hi as u8))
                    }
                    _ => Err(format!("invalid prefix range {range:?}")),
                }
            }
            _ => Err("prefix requires exactly one of byte/range".into()),
        }
    }

    pub(crate) fn width(&self) -> usize {
        1 + self
            .effects
            .iter()
            .map(|fx| fx.extra_bytes())
            .sum::<usize>()
    }

    /// 只有选择标记和操作数尺寸影响 prefix=0；地址与寄存器扩展独立。
    pub(crate) fn selects_instruction(&self) -> bool {
        self.effects
            .iter()
            .any(|fx| matches!(fx, PrefixEffect::Marker | PrefixEffect::Opsize(_)))
    }
}

impl IsaModel {
    pub(crate) fn prefix_for_byte(&self, byte: u8) -> Result<Option<&PrefixScanEntry>, String> {
        for entry in self.conventions.prefix_scan.iter().flatten() {
            let (lo, hi) = entry.bounds()?;
            if (lo..=hi).contains(&byte) {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    /// 单一效果的发射字节。REX 的低四位承载字段，其余效果必须是单字节标识。
    pub(crate) fn prefix_byte(&self, effect: PrefixEffect) -> Result<Option<u8>, String> {
        for entry in self.conventions.prefix_scan.iter().flatten() {
            if entry.effects.contains(&effect) {
                return entry.bounds().map(|(lo, _)| Some(lo));
            }
        }
        Ok(None)
    }
}

pub(crate) fn validate(model: &IsaModel) -> Result<(), String> {
    let mut occupied = [false; 256];
    let mut unique_effects = Vec::new();
    for (i, entry) in model.conventions.prefix_scan.iter().flatten().enumerate() {
        let path = format!("[conventions.prefix_scan][{i}]");
        let (lo, hi) = entry.bounds().map_err(|e| format!("{path}: {e}"))?;
        for byte in lo..=hi {
            if std::mem::replace(&mut occupied[usize::from(byte)], true) {
                return Err(format!("{path}: overlapping prefix byte 0x{byte:02X}"));
            }
        }
        // 不把多个会修改尺寸／扩展状态的效果揉在一起；否则按效果找发射字节
        // 会附带未请求的状态变化。纯标记可与一个尺寸效果共同存在。
        let mut stateful = 0;
        let mut seen = Vec::new();
        for &effect in &entry.effects {
            if seen.contains(&effect) {
                return Err(format!("{path}: duplicate prefix effect {}", effect.name()));
            }
            seen.push(effect);
            if effect != PrefixEffect::Marker {
                stateful += 1;
                if unique_effects.contains(&effect) {
                    return Err(format!(
                        "{path}: ambiguous encoding for prefix effect {}",
                        effect.name()
                    ));
                }
                unique_effects.push(effect);
            }
            match effect {
                PrefixEffect::Rex if lo & 15 != 0 || hi != lo | 15 => {
                    return Err(format!("{path}: rex requires an aligned 16-byte range"));
                }
                PrefixEffect::Opsize(_) | PrefixEffect::AddrSize(_) | PrefixEffect::Rex2
                    if lo != hi =>
                {
                    return Err(format!(
                        "{path}: {} requires one prefix byte",
                        effect.name()
                    ));
                }
                _ => {}
            }
        }
        if stateful > 1 {
            return Err(format!("{path}: conflicting state-changing prefix effects"));
        }
    }
    Ok(())
}
