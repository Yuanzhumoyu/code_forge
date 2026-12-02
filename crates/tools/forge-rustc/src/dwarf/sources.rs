//! CU 文件表是行程序与声明 DIE 的共同索引。编号是 DWARF5 的零基 ULEB128，
//! 不受目标地址位宽限制；主文件占 0，其余路径按字典序分配，保证并行编译可重复。
use code_forge::ir::SourceLocation;
use std::collections::{BTreeSet, HashMap};

pub(super) struct SourceFiles {
    pub offsets: Vec<u32>,
    pub strings: Vec<u8>,
    ids: HashMap<String, u64>,
}

impl SourceFiles {
    pub fn new<'a>(
        root: &str,
        locations: impl Iterator<Item = &'a SourceLocation>,
    ) -> Result<Self, String> {
        let paths: BTreeSet<_> = locations.map(Self::path).filter(|p| *p != root).collect();
        let mut result = Self {
            offsets: vec![],
            strings: vec![],
            ids: HashMap::new(),
        };
        for path in std::iter::once(root).chain(paths) {
            if path.contains('\0') {
                return Err("DWARF source path contains NUL".into());
            }
            let end = result
                .strings
                .len()
                .checked_add(path.len())
                .and_then(|n| n.checked_add(1))
                .ok_or("DWARF source string length overflow")?;
            u32::try_from(end).map_err(|_| "DWARF32 source strings exceed 4 GiB")?;
            result
                .ids
                .insert(path.to_owned(), result.offsets.len() as u64);
            result.offsets.push(result.strings.len() as u32);
            result.strings.extend_from_slice(path.as_bytes());
            result.strings.push(0);
        }
        Ok(result)
    }

    fn path(location: &SourceLocation) -> &str {
        location
            .file
            .as_ref()
            .map(|f| f.as_str())
            .unwrap_or("<unknown>")
    }

    pub fn id(&self, location: &SourceLocation) -> u64 {
        self.ids[Self::path(location)]
    }
}
