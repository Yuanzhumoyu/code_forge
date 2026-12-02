//! 长字面量必须以有界调用栈处理；子进程隔离栈溢出，失败不会终止整个回归集合。
#![cfg(feature = "text")]

use forge_ir::text::parser::{lexer::Token, parse_module};

fn bounded_stack(name: &str, task: fn()) {
    const CASE: &str = "FORGE_LONG_LITERAL_CASE";
    if std::env::var(CASE).as_deref() == Ok(name) {
        std::thread::Builder::new()
            // 使用Rust常规线程的2 MiB预算；未优化的生成器自身有固定状态栈帧，
            // 检查的是输入增长不能带来递归栈增长，不依赖项目主线程的8 MiB配置。
            .stack_size(2 * 1024 * 1024)
            .spawn(task)
            .unwrap()
            .join()
            .unwrap();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CASE, name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{name}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn long_escaped_global_initializer_preserves_every_byte_and_alignment() {
    bounded_stack(
        "long_escaped_global_initializer_preserves_every_byte_and_alignment",
        || {
            // 连续十六进制转义既覆盖原TLS失败形态，也不能退化成只扫描普通字符。
            let bytes = 65_536;
            let source = format!(
                "@large = global [{bytes} x i8] c\"{}\", align 65536",
                "\\41".repeat(bytes)
            );
            let module = parse_module(&source).unwrap();
            let (_, global) = module.iter_globals().next().unwrap();
            assert_eq!(global.init.as_deref(), Some(vec![b'A'; bytes].as_slice()));
            assert_eq!(global.alignment, 65_536);
        },
    );
}

#[test]
fn long_escaped_metadata_string_keeps_unicode_and_exact_token_boundaries() {
    bounded_stack(
        "long_escaped_metadata_string_keeps_unicode_and_exact_token_boundaries",
        || {
            let text = "中文\\n\\\"\\\\".repeat(65_536);
            let source = format!("\"{text}\" ret");
            let mut lexer = forge_ir::text::parser::lexer::lexer(&source);
            assert_eq!(
                lexer.next(),
                Some(Ok(Token::StrLit("中文\n\"\\".repeat(65_536))))
            );
            assert_eq!(lexer.span(), 0..source.len() - 4);
            assert_eq!(lexer.next(), Some(Ok(Token::Ret)));
            assert_eq!(lexer.span(), source.len() - 3..source.len());
            assert!(lexer.next().is_none());
        },
    );
}

#[test]
fn long_unterminated_literals_report_lexical_errors_without_stack_growth() {
    bounded_stack(
        "long_unterminated_literals_report_lexical_errors_without_stack_growth",
        || {
            for prefix in ["\"", "c\""] {
                let source = format!("{prefix}{}", "\\41".repeat(65_536));
                let mut lexer = forge_ir::text::parser::lexer::lexer(&source);
                // 未闭合c字符串按既有最长匹配规则先返回合法标识符c；
                // 后续引号仍必须产生词法错误，不能把错误提前位置当作新契约。
                if prefix == "c\"" {
                    assert_eq!(lexer.next(), Some(Ok(Token::Ident("c".into()))));
                    assert_eq!(lexer.span(), 0..1);
                }
                assert_eq!(lexer.next(), Some(Err(())));
                assert!(parse_module(&format!("@large = global [65536 x i8] {source}")).is_err());
            }
        },
    );
}
