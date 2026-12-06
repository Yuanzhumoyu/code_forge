//! `forge-isa fmt` 规范形态的 CLI 守卫（v28 P1-4）。
//!
//! 最要紧的一条是 [`shipped_specs_are_already_canonical`]：规范形态的规则是"只归一只有一种
//! 合理写法的空白"，所以 `isa/` 下的谱**今天就必须**通过 `--check`。它一旦红，说明有人给
//! `fmt` 加了会重排发行谱的规则（空行数量、数组排版之类）——那是作者的排版，不该由工具统一；
//! 要么收回那条规则，要么把这次的全部刷屏 diff 单独评审。

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_forge-isa"))
        .args(args)
        .output()
        .expect("跑 forge-isa");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// 写一个临时文件（测试结束删除），返回路径。
fn temp(name: &str, body: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("forge_isa_fmt_{}_{name}", std::process::id()));
    std::fs::write(&p, body).expect("写临时文件");
    p
}

/// 一份合法的小谱，故意写得不规范：键值两侧没有空格、行尾空白、缩进、表头带填充。
/// 文末的空行是规范形态的一部分（保留），所以期望值里原样带着。
const DIRTY: &str = "[meta]\nname=\"toy\"\n[encoding]\nkind=\"fixed\"\n  bits = 16\n\
                     [reg. gpr8 ]\ncount = 8\n[operand.g]\nkind = \"reg\"\nclass = \"gpr8\"\n\
                     [form.RR]\nfields = [\"opcode[15:12]\", \"rd[10:8]\", \"funct3[2:0]\"]\n\
                     [inst.MOV]\nform = \"RR\"\nopcode = 1\nmatch = { funct3 = 0 }\n\
                     asm = \"mv {dst:g:out}\"   \n\n\n";
const CANONICAL: &str = "[meta]\nname = \"toy\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n\
                         [reg.gpr8]\ncount = 8\n[operand.g]\nkind = \"reg\"\nclass = \"gpr8\"\n\
                         [form.RR]\nfields = [\"opcode[15:12]\", \"rd[10:8]\", \"funct3[2:0]\"]\n\
                         [inst.MOV]\nform = \"RR\"\nopcode = 1\nmatch = { funct3 = 0 }\n\
                         asm = \"mv {dst:g:out}\"\n\n\n";

/// `isa/` 下的每一份 TOML（含清单）都已经是规范形态。
#[test]
fn shipped_specs_are_already_canonical() {
    let dir = root().join("isa");
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir).expect("读 isa/ 目录") {
        let path = entry.expect("目录项").path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let shown = path.to_string_lossy().into_owned();
        let (code, stdout, stderr) = run(&["fmt", "--check", &shown]);
        assert_eq!(code, 0, "{shown} 不是规范形态：\n{stdout}\n{stderr}");
        assert!(stdout.contains("已是规范形态"), "{shown}：{stdout}");
        checked += 1;
    }
    assert!(
        checked >= 5,
        "isa/ 下应有 x86/arm64/riscv 等谱，实际核对了 {checked} 份"
    );
}

/// `--check` 逐行列出不规范的行并退出 1、不写文件；`--out` 与输入同路径即原地整理，
/// 整理后仍能校验；行尾风格沿用原文件。
#[test]
fn check_reports_then_out_fixes_in_place() {
    let file = temp("dirty", DIRTY);
    let shown = file.to_string_lossy().into_owned();

    let (code, stdout, _) = run(&["fmt", "--check", &shown]);
    assert_eq!(code, 1, "{stdout}");
    assert!(stdout.contains(":2: 需要整理"), "要按行号点名：{stdout}");
    assert!(
        stdout.contains("- name=\"toy\"") && stdout.contains("+ name = \"toy\""),
        "{stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        DIRTY,
        "`--check` 不能写文件"
    );

    let (code, stdout, stderr) = run(&["fmt", &shown, "--out", &shown]);
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CANONICAL);

    let (code, stdout, _) = run(&["fmt", "--check", &shown]);
    assert_eq!(code, 0, "整理后应通过核对：{stdout}");
    let (code, _, stderr) = run(&["validate", &shown]);
    assert_eq!(code, 0, "整理后的谱仍应合法：{stderr}");

    // stdout 与 `--out` 写出的一致。
    let (code, stdout, _) = run(&["fmt", &shown]);
    assert_eq!(code, 0);
    assert_eq!(stdout, CANONICAL);

    // `--out` 的值不会再被当成要处理的谱：开关写在谱前面也只处理那一份谱。
    let copy = temp("copy", "");
    let (code, _, stderr) = run(&["fmt", "--out", &copy.to_string_lossy(), &shown]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), CANONICAL);

    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_file(&copy);
}

/// CRLF 的谱整理后仍是 CRLF（行尾风格沿用原文件，不刷成 LF）。
#[test]
fn crlf_is_preserved() {
    let file = temp("crlf", &DIRTY.replace('\n', "\r\n"));
    let shown = file.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run(&["fmt", &shown]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, CANONICAL.replace('\n', "\r\n"));
    let _ = std::fs::remove_file(&file);
}

/// 严格 TOML 1.0：多行内联表被拒，错误指向 `{` 的行列，文件不动。
#[test]
fn multiline_inline_table_is_rejected_with_position() {
    let bad = "[meta]\nname = \"toy\"\n[inst.A]\nopcode = 0x33\nmatch = {\n  funct3 = 0,\n}\n";
    let file = temp("multiline", bad);
    let shown = file.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run(&["fmt", &shown, "--out", &shown]);
    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains("5:9: 多行内联表不是严格 TOML 1.0"),
        "要说明原因并指出行列：{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        bad,
        "被拒时不写文件"
    );
    let _ = std::fs::remove_file(&file);
}

/// 用法：`--check` 与 `--merge` 互斥；`fmt` 必须恰好一份谱。
#[test]
fn usage_errors() {
    let x86 = root().join("isa/x86.toml");
    let x86 = x86.to_string_lossy();
    let (code, _, stderr) = run(&["fmt", "--merge", "--check", &x86]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("不能与 `--merge` 同用"), "{stderr}");
    let (code, _, _) = run(&["fmt"]);
    assert_eq!(code, 2);
}
