//! 本地语料与采集表逐个双向对账；摘要校验防止等长内容改写被字节数掩盖。
use forge_test_model::Outcome;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Row {
    bytes: usize,
    lines: usize,
    sha256: String,
}

pub fn verify(root: &Path) -> Outcome {
    let parse = root.join("parse");
    match std::fs::metadata(&parse) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Outcome::Unavailable {
                reason: format!("语料缓存 {} 不存在；先运行 asm/fetch.mjs", parse.display()),
            };
        }
        Err(error) => {
            return Outcome::Failed {
                reason: format!("读取语料目录 {} 失败：{error}", parse.display()),
            };
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Outcome::Failed {
                reason: format!("语料根 {} 不是目录", parse.display()),
            };
        }
        Ok(_) => {}
    }
    let mut files = Vec::new();
    if let Err(reason) = collect(&parse, &mut files) {
        return Outcome::Failed { reason };
    }
    if files.is_empty() {
        return Outcome::Unavailable {
            reason: format!("语料缓存 {} 没有任何文件", parse.display()),
        };
    }
    match validate(root, &files) {
        Ok(()) => Outcome::Checked,
        Err(reason) => Outcome::Failed { reason },
    }
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("读取语料目录 {} 失败：{error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("读取目录项 {} 失败：{error}", dir.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| format!("读取文件类型 {} 失败：{error}", path.display()))?;
        if kind.is_dir() {
            collect(&path, files)?;
        } else if kind.is_file() {
            files.push(path);
        } else {
            return Err(format!("语料 {} 不是普通文件或目录", path.display()));
        }
    }
    Ok(())
}

fn rows(doc: &str) -> Result<BTreeMap<String, Row>, String> {
    let mut rows = BTreeMap::new();
    for line in doc.lines().filter(|line| line.starts_with("| `parse/")) {
        let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 8 {
            return Err(format!("PROVENANCE.md 数据行列数错误：{line}"));
        }
        let path = cells[0]
            .strip_prefix('`')
            .and_then(|path| path.strip_suffix('`'))
            .ok_or_else(|| format!("非法出处路径：{}", cells[0]))?;
        if path.contains(['\\', ':']) || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(format!("出处路径不是语料根内的规范相对路径：{path}"));
        }
        let number = |index: usize| {
            cells[index]
                .parse()
                .map_err(|error| format!("{path} 第 {index} 列不是计数：{error}"))
        };
        let sha256 = cells[6].trim_matches('`');
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("{path} 的 sha256 不是完整摘要"));
        }
        let row = Row {
            bytes: number(4)?,
            lines: number(5)?,
            sha256: sha256.to_ascii_lowercase(),
        };
        if rows.insert(path.to_owned(), row).is_some() {
            return Err(format!("{path} 在 PROVENANCE.md 中重复登记"));
        }
    }
    if rows.is_empty() {
        return Err("PROVENANCE.md 没有任何语料记录".into());
    }
    Ok(rows)
}

fn validate(root: &Path, files: &[PathBuf]) -> Result<(), String> {
    let doc = std::fs::read_to_string(root.join("PROVENANCE.md"))
        .map_err(|error| format!("读取 PROVENANCE.md 失败：{error}"))?;
    let mut rows = rows(&doc)?;
    for path in files {
        let relative = path
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .to_str()
            .ok_or("语料路径不是 UTF-8")?
            .replace('\\', "/");
        let row = rows
            .remove(&relative)
            .ok_or_else(|| format!("{relative} 在磁盘上存在，出处表未登记"))?;
        let bytes =
            std::fs::read(path).map_err(|error| format!("读取语料 {relative} 失败：{error}"))?;
        let lines = String::from_utf8_lossy(&bytes).lines().count();
        if (row.bytes, row.lines) != (bytes.len(), lines) {
            return Err(format!(
                "{relative} 字节／行数与出处表不一致：记录 {}/{}，实际 {}/{lines}",
                row.bytes,
                row.lines,
                bytes.len()
            ));
        }
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if digest != row.sha256 {
            return Err(format!("{relative} 的 sha256 与出处表不一致"));
        }
    }
    if !rows.is_empty() {
        return Err(format!(
            "出处表登记的语料在磁盘上缺失：{}",
            rows.keys().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}
