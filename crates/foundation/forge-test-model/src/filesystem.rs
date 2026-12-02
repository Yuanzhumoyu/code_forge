//! 守卫必须完整读取其输入；目录项和文件错误不能当作不存在的违规。
use std::fs::{DirEntry, ReadDir};
use std::path::Path;

pub fn read_dir(path: &Path) -> impl Iterator<Item = DirEntry> + '_ {
    let entries: ReadDir = std::fs::read_dir(path)
        .unwrap_or_else(|error| panic!("读取必需目录 {} 失败：{error}", path.display()));
    entries.map(move |entry| {
        entry.unwrap_or_else(|error| panic!("读取目录项 {} 失败：{error}", path.display()))
    })
}

pub fn read_text(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("读取必需文件 {} 失败：{error}", path.display()))
}

pub fn is_directory(entry: &DirEntry) -> bool {
    entry
        .file_type()
        .unwrap_or_else(|error| panic!("读取文件类型 {} 失败：{error}", entry.path().display()))
        .is_dir()
}

/// 可选模块声明候选只允许确实不存在；编码、权限及其他错误仍使守卫失败。
pub fn optional_text(path: &Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("读取候选文件 {} 失败：{error}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_invalid_inputs_cannot_yield_an_empty_successful_scan() {
        let path = std::env::temp_dir().join(format!(
            "forge-required-io-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(std::panic::catch_unwind(|| read_dir(&path).count()).is_err());
        assert!(std::panic::catch_unwind(|| read_text(&path)).is_err());
        assert!(optional_text(&path).is_none());
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(std::panic::catch_unwind(|| read_dir(&path).count()).is_err());
        assert!(std::panic::catch_unwind(|| read_text(&path)).is_err());
        assert!(std::panic::catch_unwind(|| optional_text(&path)).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
