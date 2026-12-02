//! 测试工具只来自显式环境配置和PATH，不依赖某台开发机的安装目录。
//! 路径在测试启动子进程前解析，后续改变工作目录不会改变相对配置的含义。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// LLVM工具优先使用FORGE_LLVM_BIN，未配置时按PATH次序选择。
/// 显式目录即使缺少工具也不回退，避免误用另一套LLVM掩盖配置错误。
pub fn llvm(name: &str) -> PathBuf {
    find_llvm(name).unwrap_or_else(|| {
        panic!("找不到LLVM工具 {name}；请配置FORGE_LLVM_BIN或将工具目录加入PATH")
    })
}

/// 可用性探针与必需工具使用相同解析，缺失时由矩阵生产者记录未执行。
pub fn find_llvm(name: &str) -> Option<PathBuf> {
    llvm_from(
        std::env::var_os("FORGE_LLVM_BIN").as_deref(),
        std::env::var_os("PATH").as_deref(),
        name,
    )
}

/// 可选执行器使用指定环境变量中的文件路径或命令名，其次才搜索PATH。
/// 错误的显式覆盖返回缺失，由调用方保留Unavailable或失败的证据。
pub fn find_program(override_variable: &str, name: &str) -> Option<PathBuf> {
    program_from(
        std::env::var_os(override_variable).as_deref(),
        std::env::var_os("PATH").as_deref(),
        name,
    )
}

fn llvm_from(directory: Option<&OsStr>, paths: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    let file = executable_name(name);
    match directory.filter(|value| !value.is_empty()) {
        Some(directory) => {
            let path = Path::new(directory).join(file);
            executable(&path).then(|| absolute(&path))
        }
        None => on_path(Path::new(&file), paths),
    }
}

fn program_from(explicit: Option<&OsStr>, paths: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    if let Some(explicit) = explicit.filter(|value| !value.is_empty()) {
        let path = Path::new(explicit);
        return if path.is_absolute() || path.components().count() > 1 {
            executable(path).then(|| absolute(path))
        } else {
            let name = path.to_str()?;
            on_path(Path::new(&executable_name(name)), paths)
        };
    }
    on_path(Path::new(&executable_name(name)), paths)
}

fn executable_name(name: &str) -> String {
    let suffix = std::env::consts::EXE_SUFFIX;
    if suffix.is_empty() || name.to_ascii_lowercase().ends_with(suffix) {
        name.into()
    } else {
        format!("{name}{suffix}")
    }
}

fn on_path(file: &Path, paths: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(paths?)
        .map(|directory| directory.join(file))
        .find(|candidate| executable(candidate))
        .map(|path| absolute(&path))
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.into()
    } else {
        std::env::current_dir()
            .expect("解析测试工具的当前目录")
            .join(path)
    }
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("forge-tool-path-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn tool(&self, directory: &str, name: &str) -> PathBuf {
            let path = self.0.join(directory).join(executable_name(name));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"fixture").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn path_order_skips_directories_and_preserves_spaces_and_unicode() {
        let directory = Directory::new();
        let first = directory.tool("工具 目录", "clang");
        directory.tool("later", "clang");
        let blocker = directory.0.join("blocked");
        std::fs::create_dir_all(blocker.join(executable_name("clang"))).unwrap();
        let paths = std::env::join_paths([
            blocker,
            first.parent().unwrap().into(),
            directory.0.join("later"),
        ])
        .unwrap();
        // 用参数传入环境快照，测试之间不修改进程全局PATH或环境变量。
        assert_eq!(llvm_from(None, Some(&paths), "clang"), Some(first.clone()));
        assert_eq!(program_from(None, Some(&paths), "clang"), Some(first));
        assert!(program_from(None, Some(&paths), "absent").is_none());
    }

    #[test]
    fn explicit_configuration_is_authoritative_and_supports_command_names() {
        let directory = Directory::new();
        let selected = directory.tool("selected", "clang");
        let fallback = directory.tool("fallback", "clang");
        let paths = std::env::join_paths([fallback.parent().unwrap()]).unwrap();
        let selected_directory = selected.parent().unwrap().as_os_str();
        assert_eq!(
            llvm_from(Some(selected_directory), Some(&paths), "clang"),
            Some(selected.clone())
        );
        assert_eq!(
            program_from(Some(selected.as_os_str()), Some(&paths), "clang"),
            Some(selected)
        );
        assert_eq!(
            program_from(Some(OsStr::new("clang")), Some(&paths), "unused"),
            Some(fallback)
        );
        let missing = directory.0.join("missing");
        assert!(llvm_from(Some(missing.as_os_str()), Some(&paths), "clang").is_none());
        assert!(program_from(Some(missing.as_os_str()), Some(&paths), "clang").is_none());
    }

    #[test]
    fn empty_configuration_uses_path_and_executable_suffix_is_not_duplicated() {
        let directory = Directory::new();
        let tool = directory.tool("bin", "clang");
        let paths = std::env::join_paths([tool.parent().unwrap()]).unwrap();
        assert_eq!(
            llvm_from(Some(OsStr::new("")), Some(&paths), "clang"),
            Some(tool.clone())
        );
        assert_eq!(
            program_from(Some(OsStr::new("")), Some(&paths), "clang"),
            Some(tool)
        );
        assert_eq!(
            executable_name(&executable_name("ld.lld")),
            executable_name("ld.lld")
        );
        assert!(program_from(None, None, "clang").is_none());
        assert!(llvm_from(None, None, "clang").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn path_skips_files_without_execute_permission() {
        use std::os::unix::fs::PermissionsExt;
        let directory = Directory::new();
        let blocked = directory.tool("blocked", "clang");
        let tool = directory.tool("bin", "clang");
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o644)).unwrap();
        let paths =
            std::env::join_paths([blocked.parent().unwrap(), tool.parent().unwrap()]).unwrap();
        assert_eq!(program_from(None, Some(&paths), "clang"), Some(tool));
    }
}
