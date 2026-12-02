//! 链接层重定位类型表 —— **目标约定数据**（v27 M6-98）。
//!
//! 对象文件里"这段补丁对应哪种链接器重定位"是**目标工具链事实**（LLVM 的
//! `*ELFObjectWriter::getRelocType`、rustc 的 `Target`/`TargetOptions` 都在目标层），
//! 不是 ISA 编码事实，也不该在通用库（`forge-object`）里按 `Architecture` 写分支。
//!
//! 数据来源：`conventions/*.toml` 的 `[link.<format>]` 段（见
//! `docs/reference/calling-conventions.md`）；`forge-abi` 解析后产出本表，宿主
//! （`forge-rustc`）把它交给 `forge_object::ObjectWriter`。命名重定位缺少对应格式
//! 的表项时必须拒绝；完整整数字段由显式 Integer 条目或空语义名声明。
//!
//! 条目字段（与 TOML 一一对应）：
//!
//! - `name`：**ISA 侧语义名** = `[asm.reloc.<名>]` 的表头（如 `call26`），不是宽度；
//!   同名最多一条（按 format 分开查）。
//! - `encoding`：完整整数、原生记录或引用源字段的锚点记录。
//! - 原生 `rtype`：链接器类型号（ELF `r_type` / COFF `typ` / MachO `r_type`）。
//! - 原生 `clear_bits`：链接器要重写的逻辑位段，不受宿主整数载体宽度限制。
//!   写对象前按字段端序清零——ELF 的 addend 在重定位项（RELA），
//!   COFF/MachO 的 addend 在字段里，我们的语义名条目一律按"字段已清零"处理。

/// 对象文件格式（与 `conventions/*.toml` 的 `[link.<format>]` 段同名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LinkFormat {
    Elf,
    Coff,
    MachO,
}

impl LinkFormat {
    /// TOML 段名 / 诊断名。
    pub fn as_str(self) -> &'static str {
        match self {
            LinkFormat::Elf => "elf",
            LinkFormat::Coff => "coff",
            LinkFormat::MachO => "macho",
        }
    }

    /// 从段名解析（`conventions` 校验用）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "elf" => Some(LinkFormat::Elf),
            "coff" => Some(LinkFormat::Coff),
            "macho" => Some(LinkFormat::MachO),
            _ => None,
        }
    }
}

/// 一条 `(格式, ISA 语义名) → 链接器重定位类型`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkReloc {
    pub format: LinkFormat,
    /// ISA `[asm.reloc.<名>]` 的语义名（如 `call26` / `abs64`）。
    pub name: String,
    pub encoding: LinkEncoding,
}

/// 对象出口所需的字段编码契约；名称和宽度均不能替代这个声明。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "encoding", rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkEncoding {
    /// 完整连续整数字段；按 RelocKind 交给对象编码器选择类型并清除全字段。
    /// 使用空结构变体使 serde 拒绝多余的 native 属性，避免误写配置静默生效。
    Integer {},
    /// 目标原生记录；由目标声明格式类型号和需要清除的指令位域。
    Native {
        #[serde(rename = "type")]
        rtype: u32,
        /// 从字段最低有效位计数；必须显式声明，空表表示没有位需要清零。
        /// 按 start 升序且不重叠；字段宽度与端序仍取自每条重定位记录。
        clear_bits: Vec<LinkBitRange>,
    },
    /// 链接器通过另一条重定位的位置寻找完整表达式；本记录引用局部锚点，addend 为零。
    /// anchor 是同格式的源语义名，offset 是从本字段到源字段的有符号字节距离。
    Anchored {
        #[serde(rename = "type")]
        rtype: u32,
        clear_bits: Vec<LinkBitRange>,
        anchor: String,
        offset: i64,
    },
}

/// 半开逻辑位段 [start, start + width)。它描述编码位域，不描述指针或寄存器宽度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkBitRange {
    pub start: u32,
    pub width: u32,
}

impl LinkEncoding {
    /// 不依赖某条重定位的静态结构检查；实际字段边界由对象出口另行核对。
    pub fn validate(&self) -> Result<(), forge_ir::IrError> {
        if let Self::Anchored { anchor, offset, .. } = self
            && (anchor.trim().is_empty()
                || anchor.trim() != anchor
                || anchor.as_bytes().contains(&0)
                || *offset == 0)
        {
            return Err(forge_ir::IrError::Semantic(
                "invalid object relocation anchor".into(),
            ));
        }
        if let Self::Native { clear_bits, .. } | Self::Anchored { clear_bits, .. } = self {
            let mut previous_end = 0;
            for range in clear_bits {
                let end = range.start.checked_add(range.width).ok_or_else(|| {
                    forge_ir::IrError::Semantic(
                        "object relocation bit range overflows its index carrier".into(),
                    )
                })?;
                if range.width == 0 || range.start < previous_end {
                    return Err(forge_ir::IrError::Semantic(
                        "object relocation bit ranges must be nonempty, ordered and disjoint"
                            .into(),
                    ));
                }
                previous_end = end;
            }
        }
        Ok(())
    }
}

/// 目标约定的链接层重定位表；空表只能导出未命名的完整整数 fixup。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkRelocTable {
    entries: Vec<LinkReloc>,
}

impl LinkRelocTable {
    pub fn new(entries: Vec<LinkReloc>) -> Self {
        Self { entries }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[LinkReloc] {
        &self.entries
    }

    /// 公共构造与插件解码都必须检查；不能用先插入优先隐藏同名冲突。
    pub fn validate(&self) -> Result<(), forge_ir::IrError> {
        let mut keys = std::collections::BTreeSet::new();
        for entry in &self.entries {
            if entry.name.trim().is_empty()
                || entry.name.as_bytes().contains(&0)
                || !keys.insert((entry.format, entry.name.as_str()))
            {
                return Err(forge_ir::IrError::Semantic(
                    "empty, invalid or duplicate object relocation identity".into(),
                ));
            }
            entry.encoding.validate()?;
            if let LinkEncoding::Anchored { anchor, .. } = &entry.encoding {
                let source = self.lookup(entry.format, anchor).ok_or_else(|| {
                    forge_ir::IrError::Semantic(
                        "missing object relocation anchor declaration".into(),
                    )
                })?;
                if !matches!(source.encoding, LinkEncoding::Native { .. }) {
                    return Err(forge_ir::IrError::Semantic(
                        "object relocation anchor must reference a native source".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// 按 `(格式, 语义名)` 查；使用前必须验证整表。
    pub fn lookup(&self, format: LinkFormat, name: &str) -> Option<&LinkReloc> {
        self.entries
            .iter()
            .find(|e| e.format == format && e.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_declarations_require_one_native_source_in_the_same_format() {
        let source = LinkReloc {
            format: LinkFormat::Elf,
            name: "external.upper".into(),
            encoding: LinkEncoding::Native {
                rtype: 23,
                clear_bits: vec![],
            },
        };
        let child = LinkReloc {
            format: LinkFormat::Elf,
            name: "external.lower".into(),
            encoding: LinkEncoding::Anchored {
                rtype: 24,
                clear_bits: vec![],
                anchor: source.name.clone(),
                offset: -4,
            },
        };
        // 顺序不是契约；其他架构也能声明向前锚点，不依赖固定指令宽度。
        for offset in [-4096, -4, 3, 17] {
            let mut child = child.clone();
            if let LinkEncoding::Anchored {
                offset: distance, ..
            } = &mut child.encoding
            {
                *distance = offset;
            }
            LinkRelocTable::new(vec![child, source.clone()])
                .validate()
                .unwrap();
        }
        for replacement in [
            None,
            Some(LinkEncoding::Integer {}),
            Some(child.encoding.clone()),
        ] {
            let mut entries = vec![child.clone()];
            if let Some(encoding) = replacement {
                entries.push(LinkReloc {
                    encoding,
                    ..source.clone()
                });
            }
            assert!(LinkRelocTable::new(entries).validate().is_err());
        }
        let other_format = LinkReloc {
            format: LinkFormat::Coff,
            ..source.clone()
        };
        assert!(
            LinkRelocTable::new(vec![child.clone(), other_format])
                .validate()
                .is_err()
        );
        assert!(
            LinkRelocTable::new(vec![child, source.clone(), source])
                .validate()
                .is_err()
        );
        for (anchor, offset) in [("", -4), (" upper", -4), ("upper\0", -4), ("upper", 0)] {
            assert!(
                LinkEncoding::Anchored {
                    rtype: 24,
                    clear_bits: vec![],
                    anchor: anchor.into(),
                    offset,
                }
                .validate()
                .is_err()
            );
        }
    }

    #[test]
    fn lookup_is_format_scoped() {
        let t = LinkRelocTable::new(vec![
            LinkReloc {
                format: LinkFormat::Elf,
                name: "call26".into(),
                encoding: LinkEncoding::Native {
                    rtype: 283,
                    clear_bits: vec![LinkBitRange {
                        start: 0,
                        width: 26,
                    }],
                },
            },
            LinkReloc {
                format: LinkFormat::Coff,
                name: "call26".into(),
                encoding: LinkEncoding::Native {
                    rtype: 0x000B,
                    clear_bits: vec![LinkBitRange {
                        start: 0,
                        width: 26,
                    }],
                },
            },
        ]);
        assert_eq!(
            t.lookup(LinkFormat::Elf, "call26").unwrap().encoding,
            LinkEncoding::Native {
                rtype: 283,
                clear_bits: vec![LinkBitRange {
                    start: 0,
                    width: 26
                }]
            }
        );
        assert_eq!(
            t.lookup(LinkFormat::Coff, "call26").unwrap().encoding,
            LinkEncoding::Native {
                rtype: 0x000B,
                clear_bits: vec![LinkBitRange {
                    start: 0,
                    width: 26
                }]
            }
        );
        assert!(t.lookup(LinkFormat::MachO, "call26").is_none());
        assert!(t.lookup(LinkFormat::Elf, "jump26").is_none());
    }
}
