//! 金标刷新和验收使用同一文件格式；刷新不比较基线，明确交付未验证结果。
use forge_test_model::Outcome;
use std::collections::BTreeMap;
use std::path::Path;

pub fn verify(path: &Path, actual: &BTreeMap<String, String>, update: bool) -> Outcome {
    assert!(!actual.is_empty(), "金标用例为空");
    for (case, bytes) in actual {
        assert!(!bytes.is_empty(), "{case} 编译产物为空，金标没有意义");
    }
    if update {
        let mut text = String::from(
            "# v30 生成码金标（FORGE_UPDATE_GOLDEN=1 生成；只允许在确认字节差异有理由时更新）\n",
        );
        for (case, hex) in actual {
            text.push_str(case);
            text.push('\t');
            text.push_str(hex);
            text.push('\n');
        }
        std::fs::create_dir_all(path.parent().expect("金标父目录")).expect("创建金标目录");
        std::fs::write(path, text).expect("写金标夹具");
        return Outcome::Unavailable {
            reason: format!(
                "已更新金标 {}，未比较原基线；需要独立运行验证",
                path.display()
            ),
        };
    }
    let text = forge_test_model::filesystem::read_text(path);
    let mut expected = BTreeMap::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (case, bytes) = line.split_once('\t').expect("金标数据行缺少 TAB 分隔");
        assert!(
            expected
                .insert(case.to_owned(), bytes.trim().to_owned())
                .is_none(),
            "金标重复用例：{case}"
        );
    }
    assert_eq!(
        expected.keys().collect::<Vec<_>>(),
        actual.keys().collect::<Vec<_>>(),
        "金标用例集合与夹具不一致"
    );
    for (case, got) in actual {
        let want = &expected[case];
        let offset = want
            .bytes()
            .zip(got.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or(want.len().min(got.len()));
        assert_eq!(
            want, got,
            "{case} 机器码变了，首个差异在 hex 字符 {offset}；需要解释差异并 review"
        );
    }
    Outcome::Compiled
}
