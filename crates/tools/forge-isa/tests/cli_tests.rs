//! `forge-isa` CLI 集成测试（v18 S7b）：直接跑二进制，断言退出码与输出。
//!
//! 覆盖：validate（好/坏谱）、insts（文本 + JSON）、explain（模板来源 + 未知指令）、
//! diff（相同/不同）、用法错误退出码、`--help`/`--version`。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 仓库根：`crates/tools/forge-isa` 上溯三级。
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn isa(name: &str) -> String {
    root().join("isa").join(name).to_string_lossy().to_string()
}

fn fixture(name: &str) -> String {
    root()
        .join("crates/backend/forge-codegen/tests/isa")
        .join(name)
        .to_string_lossy()
        .to_string()
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Out {
    let out = Command::new(env!("CARGO_BIN_EXE_forge-isa"))
        .args(args)
        .output()
        .expect("跑 forge-isa");
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// 写一个临时谱文件（测试结束删除）。
fn temp_spec(name: &str, body: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("forge_isa_cli_{}_{name}", std::process::id()));
    std::fs::write(&p, body).expect("写临时谱");
    p
}

#[test]
fn validate_shipped_isas_ok() {
    let out = run(&[
        "validate",
        &isa("x86.toml"),
        &isa("riscv64.toml"),
        &isa("arm64.toml"),
    ]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(out.stdout.contains("OK"), "{}", out.stdout);
    assert!(out.stdout.contains("ISA = x86_64"), "{}", out.stdout);
}

#[test]
fn migrate_shared_asm_macros_and_validate_idempotently() {
    let old = temp_spec(
        "old_family.toml",
        r#"
[meta]
name = "macro"
[encoding]
kind = "fixed"
bits = 32
[reg.gpr32]
count = 8
[operand.g]
kind = "reg"
class = "gpr32"
[family.ALU]
body = { opcode = 1 }
rows = [
  { inst = "ADD", asm = "add {dst:g:inout}", opcode = 1 }, # 保留变体说明
  { inst = "CMP", asm = "cmp {dst:g}", opcode = 2 },
]
"#,
    );
    let target = temp_spec("new_family.toml", "");
    let migrated = run(&[
        "migrate",
        old.to_str().unwrap(),
        "--out",
        target.to_str().unwrap(),
    ]);
    let text = std::fs::read_to_string(&target).unwrap();
    let valid = run(&["validate", target.to_str().unwrap()]);
    let again = run(&["migrate", target.to_str().unwrap()]);
    let _ = std::fs::remove_file(old);
    let _ = std::fs::remove_file(target);
    assert_eq!(migrated.code, 0, "{}", migrated.stderr);
    assert!(
        text.contains("${mn}") && text.contains("${role=inout}"),
        "{text}"
    );
    assert!(
        text.contains("# 保留变体说明") && !text.contains("body ="),
        "{text}"
    );
    assert_eq!(valid.code, 0, "{} {}", valid.stdout, valid.stderr);
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert_eq!(again.stdout, text, "再次迁移必须逐字不变");
}

#[test]
fn validate_reports_diagnostics_with_position() {
    // 未声明的 `form` → DSL-INST 诊断，带 行:列。
    let bad = temp_spec(
        "bad.toml",
        r#"
[meta]
name = "bad"
[encoding]
kind = "fixed"
bits = 32
[reg.gpr32]
count = 8
[operand.g]
kind = "reg"
class = "gpr32"
[inst.I]
form = "NOPE"
opcode = 1
asm = "i"
"#,
    );
    let out = run(&["validate", bad.to_str().unwrap()]);
    let _ = std::fs::remove_file(&bad);
    assert_eq!(out.code, 1, "应报错退出 1：{}", out.stdout);
    assert!(
        out.stdout.contains("DSL-INST") && out.stdout.contains("NOPE"),
        "{}",
        out.stdout
    );
    // `路径:行:列: 码: 消息` 形态（可点击）。
    let first = out.stdout.lines().next().unwrap_or("");
    assert!(
        first.contains(":1:") || first.contains(":2:"),
        "应带行号：{first}"
    );
}

#[test]
fn insts_lists_expanded_instructions() {
    let out = run(&["insts", &isa("riscv64.toml")]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    // 指令总数**不写字面量**（B2 口径）：读 `asm/ratchet/pins.txt` 的 `spec_totals` 快照，
    // 与守卫/棘轮同源。谱变了只需 `FORGE_PIN_WRITE=1` 刷快照一次，这里不会再漂。
    let pins = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../crates/tools/forge-tests/asm/ratchet/pins.txt"),
    )
    .expect("asm/ratchet/pins.txt 应当存在");
    let want_riscv = pins
        .lines()
        .find_map(|l| l.strip_prefix("spec_totals = "))
        .and_then(|v| v.split(',').find_map(|kv| kv.strip_prefix("riscv64:")))
        .expect("spec_totals 里应有 riscv64:<数>");
    assert!(
        out.stdout.contains(&format!("{want_riscv} 条指令")),
        "期望 {want_riscv} 条指令：{}",
        out.stdout
    );
    // 模板展开出的实例也在列表里（SLLW 来自 [family.*] 的 rows 行）。
    assert!(out.stdout.contains("SLLW"), "{}", out.stdout);
    assert!(out.stdout.contains("template="), "{}", out.stdout);
}

#[test]
fn insts_json_is_machine_readable() {
    let out = run(&["insts", &fixture("demo_mixed16_32.toml"), "--json"]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let t = out.stdout.trim();
    assert!(t.starts_with('{') && t.ends_with('}'), "{t}");
    assert!(t.contains("\"width_bits\":16"), "{t}");
    assert!(t.contains("\"width_bits\":32"), "{t}");
    assert!(t.contains("\"name\":\"LADD32\""), "{t}");
}

#[test]
fn explain_shows_template_provenance() {
    let out = run(&["explain", &isa("arm64.toml"), "ADDREGW"]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(
        out.stdout.contains("[family.ADDREG] 第 2 行"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("生效规格"), "{}", out.stdout);
    assert!(out.stdout.contains("opcode = 0xb"), "{}", out.stdout);
}

#[test]
fn explain_unknown_instruction_fails() {
    let out = run(&["explain", &isa("arm64.toml"), "NO_SUCH_INST"]);
    assert_eq!(out.code, 1);
    assert!(out.stdout.contains("没有名为"), "{}", out.stdout);
}

#[test]
fn diff_same_file_is_identical() {
    let out = run(&["diff", &isa("arm64.toml"), &isa("arm64.toml")]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(out.stdout.contains("规格完全相同"), "{}", out.stdout);
}

#[test]
fn diff_detects_added_instructions() {
    let out = run(&["diff", &isa("x86.toml"), &fixture("demo.toml")]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(out.stdout.contains("  + "), "{}", out.stdout);
    assert!(out.stdout.contains("共 "), "{}", out.stdout);
}

#[test]
fn usage_errors_exit_2() {
    let no_args = run(&[]);
    assert_eq!(no_args.code, 2, "缺子命令应退出 2");
    assert!(no_args.stderr.contains("用法"), "{}", no_args.stderr);
    let unknown = run(&["nope"]);
    assert_eq!(unknown.code, 2);
    assert!(unknown.stderr.contains("未知子命令"), "{}", unknown.stderr);
    let too_few = run(&["diff", &isa("x86.toml")]);
    assert_eq!(too_few.code, 2);
}

#[test]
fn help_and_version() {
    let help = run(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("validate"), "{}", help.stdout);
    assert!(help.stdout.contains("schema"), "{}", help.stdout);
    let ver = run(&["--version"]);
    assert_eq!(ver.code, 0);
    assert!(ver.stdout.contains("forge-isa "), "{}", ver.stdout);
}

#[test]
fn schema_prints_json_and_writes_file() {
    let out = run(&["schema"]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let t = out.stdout.trim();
    assert!(t.starts_with('{') && t.ends_with('}'), "{t}");
    assert!(t.contains("\"$schema\""), "{t}");
    assert!(t.contains("\"encoding\""), "{t}");
    assert!(t.contains("\"kind\""), "{t}");

    // `--out` 写出的内容与 stdout 相同（仓库根那份 `isa-dsl.schema.json` 就是这样生成的）。
    let file =
        std::env::temp_dir().join(format!("forge_isa_cli_schema_{}.json", std::process::id()));
    let w = run(&["schema", "--out", file.to_str().unwrap()]);
    assert_eq!(w.code, 0, "stderr={}", w.stderr);
    let written = std::fs::read_to_string(&file).expect("读到写出的 schema");
    let _ = std::fs::remove_file(&file);
    assert_eq!(written.trim_end(), t, "--out 内容应与 stdout 一致");
}

#[test]
fn validate_accepts_schema_comment() {
    // `#:schema` 只是 TOML 注释：不得影响解析（编辑器补全用）。
    let spec = temp_spec(
        "with_schema_comment.toml",
        "#:schema ../../../isa-dsl.schema.json\n[meta]\nname = \"cmt\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n[reg.gpr32]\ncount = 8\n[operand.g]\nkind = \"reg\"\nclass = \"gpr32\"\n[inst.N]\nform = \"R\"\nopcode = 1\nasm = \"n {d:g:out}\"\n[form.R]\nfields = [\n  \"op[7:0]\",\n  \"rd[10:8]\",\n]\n",
    );
    let out = run(&["validate", spec.to_str().unwrap()]);
    let _ = std::fs::remove_file(&spec);
    assert_eq!(out.code, 0, "stdout={}", out.stdout);
}

// ───────────────── 多文件组合：include / [[override]] / fmt（v18 S7d）─────────────────

/// 建一个临时目录：`frag.toml`（片段）+ `root.toml`（include 它）。返回 (目录, 根路径)。
fn temp_multi_file(name: &str, frag: &str, root: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("forge_isa_cli_inc_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    std::fs::write(dir.join("frag.toml"), frag).expect("写片段");
    let root_path = dir.join("root.toml");
    std::fs::write(&root_path, root).expect("写根");
    (dir, root_path)
}

/// 多文件谱（夹具：片段 + 根 + `[[override]]`）能通过校验，且两条指令都在。
#[test]
fn validate_and_insts_accept_multi_file_spec() {
    let root = fixture("include_root.toml");
    let v = run(&["validate", &root]);
    assert_eq!(v.code, 0, "stdout={}", v.stdout);
    assert!(v.stdout.contains("ISA = demo_include"), "{}", v.stdout);

    let i = run(&["insts", &root]);
    assert_eq!(i.code, 0, "stderr={}", i.stderr);
    assert!(i.stdout.contains("2 条指令"), "{}", i.stdout);
    assert!(
        i.stdout.contains("IADD") && i.stdout.contains("ISUB"),
        "片段里的 IADD 与根里的 ISUB 都应在：{}",
        i.stdout
    );
    // 根文件的 `[[override]] key = "meta.version"` 生效（片段的旧值被替换）。
    assert!(i.stdout.contains("18.0-include"), "{}", i.stdout);

    let j = run(&["insts", &root, "--json"]);
    assert_eq!(j.code, 0, "stderr={}", j.stderr);
    assert!(
        j.stdout.contains("\"version\":\"18.0-include\""),
        "{}",
        j.stdout
    );
}

/// `[[override]]` 拼错目标键：加载期错误归 `DSL-INCLUDE`（组合层，不是"无节可归"的
/// `DSL-OTHER`），并给出"最接近"的真实点分路径。
#[test]
fn validate_reports_misspelled_override_as_dsl_include_with_suggestion() {
    let (dir, root) = temp_multi_file(
        "override_typo",
        "[meta]\nname = \"x\"\nendian = \"little\"\n",
        "include = [\"frag.toml\"]\n[[override]]\nkey = \"meta.endiann\"\nvalue = \"big\"\n",
    );
    let out = run(&["validate", root.to_str().unwrap()]);
    let text = format!("{}{}", out.stdout, out.stderr);
    assert_eq!(out.code, 1, "text={text}");
    assert!(text.contains("DSL-INCLUDE"), "加载期错误应归组合层：{text}");
    assert!(!text.contains("DSL-OTHER"), "不该再落无节可归：{text}");
    assert!(
        text.contains("最接近：'meta.endian'"),
        "应建议真实键：{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `fmt --merge`：把多文件谱折叠成单文件——写出的文本**不含** `include`/`[[override]]`，
/// 仍能独立校验，且与 stdout 一致；再合并一次结果不变（幂等）。
///
/// v28 P1-4 起合并是显式的 `--merge`；不带它的 `fmt` 是规范形态整理（`tests/fmt_canonical.rs`）。
#[test]
fn fmt_folds_multi_file_into_single_spec() {
    let root = fixture("include_root.toml");
    let out_file =
        std::env::temp_dir().join(format!("forge_isa_cli_fmt_{}.toml", std::process::id()));
    let w = run(&["fmt", "--merge", &root, "--out", out_file.to_str().unwrap()]);
    assert_eq!(w.code, 0, "stderr={}", w.stderr);
    assert!(w.stdout.contains("来源 2 个文件"), "{}", w.stdout);

    let folded = std::fs::read_to_string(&out_file).expect("读折叠结果");
    assert!(
        !folded.lines().any(|l| l.starts_with("include =")),
        "折叠后不应含组合键 `include`：\n{folded}"
    );
    assert!(
        !folded
            .lines()
            .any(|l| l.trim_start().starts_with("[[override]]")),
        "折叠后不应含组合键 `[[override]]`：\n{folded}"
    );
    assert!(
        folded.contains("IADD") && folded.contains("ISUB"),
        "折叠后两条指令都在"
    );

    // stdout（不带 --out）= 同一份文本。
    let s = run(&["fmt", "--merge", &root]);
    assert_eq!(s.code, 0, "stderr={}", s.stderr);
    assert_eq!(
        s.stdout.trim_end(),
        folded.trim_end(),
        "stdout 与 --out 应一致"
    );

    // 折叠结果是一份独立可用的谱。
    let v = run(&["validate", out_file.to_str().unwrap()]);
    assert_eq!(v.code, 0, "stdout={}", v.stdout);

    // 幂等：对折叠结果再合并，逐字不变。
    let again = run(&["fmt", "--merge", out_file.to_str().unwrap()]);
    assert_eq!(again.code, 0, "stderr={}", again.stderr);
    assert_eq!(again.stdout.trim_end(), folded.trim_end(), "合并应幂等");
    let _ = std::fs::remove_file(&out_file);
}

/// 多文件诊断指向**真正写那一行的文件**（不是合并文本的行号）。
#[test]
fn diagnostics_point_at_the_included_file() {
    // 片段里故意写一个未声明的寄存器类：错误必须落在 `frag.toml` 上。
    let (dir, root) = temp_multi_file(
        "diag",
        "[reg.gpr32]\ncount = 4\n\n[operand.r]\nkind = \"reg\"\nclass = \"nope\"\n",
        "include = [\"frag.toml\"]\n\n[meta]\nname = \"multi\"\n\n[encoding]\nkind = \"fixed\"\nbits = 16\n\n[inst.BAD]\nopcode = 1\nasm = \"bad {d:r:out}\"\n",
    );
    let out = run(&["validate", root.to_str().unwrap()]);
    assert_eq!(out.code, 1, "应报错：{}", out.stdout);
    assert!(
        out.stdout.contains("frag.toml:"),
        "诊断应指向片段文件：{}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("读不到文件"),
        "不应退化成「读不到文件」：{}",
        out.stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 缺文件 / 覆盖目标不存在 —— 两种都必须是**点名具体文件/键**的明确错误。
#[test]
fn include_errors_are_explicit() {
    let (dir, root) = temp_multi_file(
        "missing",
        "[reg.gpr32]\ncount = 4\n",
        "include = [\"nope.toml\"]\n[meta]\nname = \"x\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n",
    );
    let out = run(&["validate", root.to_str().unwrap()]);
    assert_eq!(out.code, 1);
    assert!(
        out.stdout.contains("nope.toml"),
        "错误应点名缺的 include 文件：{}",
        out.stdout
    );

    // `[[override]]` 指向不存在的键 → 明确报错（拼错不静默）。
    let (dir2, root2) = temp_multi_file(
        "override",
        "[reg.gpr32]\ncount = 4\n",
        "include = [\"frag.toml\"]\n[[override]]\nkey = \"meta.version\"\nvalue = \"9\"\n[meta]\nname = \"x\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n",
    );
    let out2 = run(&["validate", root2.to_str().unwrap()]);
    assert_eq!(out2.code, 1);
    assert!(
        out2.stdout.contains("meta.version"),
        "错误应点名覆盖键：{}",
        out2.stdout
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

// ─────────────────────── test（v19 V3a）───────────────────────

/// `test` 的用法/环境错误：谱不存在 ⇒ 退出 2（**不进编译**，因此这个用例很快）。
#[test]
fn test_subcommand_usage_errors_exit_2() {
    let out = run(&["test", "no/such/spec.toml"]);
    assert_eq!(out.code, 2, "stdout={} stderr={}", out.stdout, out.stderr);
    assert!(out.stderr.contains("读不到谱"), "{}", out.stderr);

    let out = run(&["test"]);
    assert_eq!(out.code, 2, "缺参数应是用例错误");
    assert!(
        out.stderr.contains("test 需要恰好一个谱文件"),
        "{}",
        out.stderr
    );
}

/// `abi` 子命令（v20 A1）：约定/绑定数据 + 谱的能力视图，全部**不需要后端**。
///
/// 三份发行谱的代表签名均应可规划，包括 AAPCS64 HFA4 返回。
/// 能力缺口另用明确缩窄 FP 槽的夹具检查，避免把旧的实现限制永久写成期望。
#[test]
fn abi_check_accepts_shipped_representative_signatures() {
    let out = run(&[
        "abi",
        "check",
        &isa("x86.toml"),
        &isa("riscv64.toml"),
        &isa("arm64.toml"),
    ]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(out.stdout.contains("== x86_64"), "{}", out.stdout);
    assert!(out.stdout.contains("✓ win64"), "{}", out.stdout);
    assert!(out.stdout.contains("✓ sysv64"), "{}", out.stdout);
    assert!(out.stdout.contains("✓ lp64d"), "{}", out.stdout);
    assert!(out.stdout.contains("✓ aapcs64"), "{}", out.stdout);
    assert!(
        out.stdout.contains("合计：硬错 0，规划缺口 0"),
        "{}",
        out.stdout
    );
    // 固定用途/链接寄存器也读得对（谱里的事实）。
    assert!(out.stdout.contains("链接寄存器 X30"), "{}", out.stdout);
}

#[test]
fn abi_check_reports_instruction_contracts_without_synthetic_widths() {
    let out = run(&["abi", "check", &fixture("move_features16.toml")]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        out.stdout
            .contains("FLOAT24 roles=[] data_bits=24 requires=[move.float24]"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("FPR(48)") && out.stdout.contains("registers="),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("RET roles=[ret] data_bits=—"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("实际编译仍须验证指令与帧能力"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("ret@16") && !out.stdout.contains("gpr_mov@"));
}

/// **变参状态如实上报**（v20 V5/V6）：`abi check` 除了代表签名，还要把"这份约定的变参在这台
/// 机器上处于什么状态"写成一行 `ℹ 变参 …`——按形状数据说（`win64` 是调用方 home 区、
/// `sysv64` 是寄存器保存区 + 溢出区），不是按约定名分支。
///
/// 关键：这一行是 `ℹ`（已知状态）而**不是** `⚠ GAP`——它不该改变退出码（缺口语义 =
/// "这台机器做不了"）。守卫同时钉住"不加缺口"。
#[test]
fn abi_check_reports_the_variadic_state() {
    let out = run(&["abi", "check", &isa("x86.toml")]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(
        out.stdout.contains("ℹ 变参 win64：形状 `win64_home`")
            && out.stdout.contains("调用方 home 保存区 + 线性游标"),
        "win64 的变参必须报告单游标 home 布局：{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("ℹ 变参 sysv64：")
            && out.stdout.contains("sysv_reg_save")
            && out.stdout.contains("寄存器保存区"),
        "sysv64 的变参需要保存区：{}",
        out.stdout
    );
    // 只是 ℹ：两份约定仍然各自"全部可规划 / 硬错 0 / 缺口 0"。
    assert!(out.stdout.contains("硬错 0"), "{}", out.stdout);
    assert!(
        out.stdout.contains("合计：硬错 0，规划缺口 0"),
        "变参状态不该被算成缺口：{}",
        out.stdout
    );

    let out = run(&["abi", "check", &isa("riscv64.toml")]);
    assert!(
        out.stdout.contains("ℹ 变参 lp64d：形状 `riscv_save_area`")
            && out.stdout.contains("保存区（与栈实参连续）+ 线性游标"),
        "lp64d 的变参 = 紧贴入口 sp 的保存区 + 线性游标（定本形态）：{}",
        out.stdout
    );
    // **可疑组合的告警不该再出现**（2026-10-01 照定本改完之后）：那条告警抓的是"声明了保存区
    // 却让未命名实参只走栈"，lp64d 现在 `variadic_stack_only = false` 且保存区要求连续 ⇒ 自洽
    // 且符合定本。告警本身仍检查自定义规则。
    assert!(
        !out.stdout.contains("可能不符合 psABI 定本"),
        "lp64d 已按定本改完，不该再有可疑组合告警：{}",
        out.stdout
    );
}

#[test]
fn abi_check_strict_fails_on_gaps() {
    let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/abi_narrow_fp.toml");
    let out = run(&["abi", "check", spec.to_str().unwrap()]);
    assert_eq!(out.code, 0, "stdout={} stderr={}", out.stdout, out.stderr);
    assert!(out.stdout.contains("GAP aapcs64/hfa4"), "{}", out.stdout);
    assert!(out.stdout.contains("硬错 0"), "{}", out.stdout);
    let strict = run(&["abi", "check", spec.to_str().unwrap(), "--strict"]);
    assert_eq!(
        strict.code, 1,
        "stdout={} stderr={}",
        strict.stdout, strict.stderr
    );
    assert_eq!(out.stdout, strict.stdout, "strict 只改变缺口的退出码");
    let out = run(&[
        "abi",
        "check",
        &isa("x86.toml"),
        &isa("arm64.toml"),
        &isa("riscv64.toml"),
        "--strict",
    ]);
    assert_eq!(out.code, 0, "stdout={}", out.stdout);
}

#[test]
fn abi_list_shows_builtin_data() {
    let out = run(&["abi", "list"]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    for want in ["win64", "sysv64", "aapcs64", "lp64d", "x86_64", "riscv64"] {
        assert!(out.stdout.contains(want), "缺 {want}：{}", out.stdout);
    }
    // win64 的关键事实：32 字节 shadow、按位置计数，变参先寄存器再栈。
    assert!(out.stdout.contains("shadow=32"), "{}", out.stdout);
    assert!(out.stdout.contains("位置=ByPosition"), "{}", out.stdout);
    assert!(out.stdout.contains("保存池="), "{}", out.stdout);
    // 隐藏 sret 是**源参数形态**（第 0 个整数参数 = RCX），不是专用固定槽：
    // 规则给 `input = { kind = "source_parameter", pool = "int" }`，回显在 ret_int[0]。
    assert!(
        out.stdout.contains("sret=inreg=false source-parameter int"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("→ ret_int[0]"), "{}", out.stdout);

    let json = run(&["abi", "list", "--json"]);
    assert_eq!(json.code, 0);
    let data: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    let win64 = data["conventions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["name"] == "win64")
        .unwrap();
    assert_eq!(win64["sret"][0]["input"]["kind"], "source_parameter");
    assert_eq!(win64["sret"][0]["input"]["pool"], "int");
    assert_eq!(win64["sret"][0]["input"]["start_align"], "none");
    assert_eq!(win64["sret"][0]["input"]["on_exhaustion"], "preserve");
    assert_eq!(win64["sret"][0]["echo"]["pool"], "ret_int");
    assert_eq!(win64["sret"][0]["echo"]["slot"], 0);
    assert_eq!(win64["sret"][0]["inreg"], false);
    assert_eq!(win64["va_list"], "win64_home");
    assert!(
        json.stdout.contains("\"position\": \"ByPosition\""),
        "{}",
        json.stdout
    );
    assert!(
        json.stdout.contains("\"conv\": \"win64\""),
        "{}",
        json.stdout
    );
    assert!(
        json.stdout.contains("\"callee_saved\": {\"pools\": [\"cs_gpr\", \"cs_fpr\"], \"includes_fp\": true, \"includes_link\": false}"),
        "{}",
        json.stdout
    );
}

#[test]
fn abi_plan_prints_a_deterministic_plan() {
    let out = run(&[
        "abi",
        "plan",
        &isa("x86.toml"),
        "--conv",
        "win64",
        "--sig",
        "i64, f64 -> i64",
    ]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(out.stdout.contains("conv win64"), "{}", out.stdout);
    // win64 是**按位置**计数：第 2 个参数（浮点）应落在 XMM1。
    assert!(
        out.stdout.contains("arg a0 size=8 -> reg RCX"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("arg a1 size=8 -> reg XMM1"),
        "{}",
        out.stdout
    );
    // 标量返回在 RAX（返回池），不是参数池的 RCX。
    assert!(out.stdout.contains("ret reg RAX"), "{}", out.stdout);
    // 主 ABI 视图 XMM 只保留低 128 位，CLI 也必须看到可分配宽视图的破坏高位。
    assert!(
        out.stdout.contains("VEC(512):6[128..512]"),
        "{}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("GPR(64):16["),
        "仅可编码的寄存器不得进入破坏集"
    );
    // 同一输入两次必须逐字节一致。
    let again = run(&[
        "abi",
        "plan",
        &isa("x86.toml"),
        "--conv",
        "win64",
        "--sig",
        "i64, f64 -> i64",
    ]);
    assert_eq!(out.stdout, again.stdout);
}

#[test]
fn abi_plan_fails_closed_on_gaps() {
    // 真 AArch64 的 HFA4 可规划；同名但窄 FP 槽的合成目标必须明确拒绝。
    let out = run(&[
        "abi",
        "plan",
        &isa("arm64.toml"),
        "--conv",
        "aapcs64",
        "--sig",
        "hfa4 -> hfa4",
    ]);
    assert_eq!(out.code, 0, "stdout={} stderr={}", out.stdout, out.stderr);
    let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/abi_narrow_fp.toml");
    let out = run(&[
        "abi",
        "plan",
        spec.to_str().unwrap(),
        "--conv",
        "aapcs64",
        "--sig",
        "hfa4 -> hfa4",
    ]);
    assert_eq!(out.code, 1, "stdout={} stderr={}", out.stdout, out.stderr);
    assert!(out.stdout.contains("载体不一致"), "{}", out.stdout);

    // 用法错误：缺 --conv / 看不懂的类型。
    let out = run(&["abi", "plan", &isa("x86.toml"), "--sig", "i64"]);
    assert_eq!(out.code, 2, "{}", out.stderr);
    let out = run(&[
        "abi",
        "plan",
        &isa("x86.toml"),
        "--conv",
        "win64",
        "--sig",
        "banana",
    ]);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains("看不懂的类型"), "{}", out.stderr);
}

/// `test` 的**端到端**：现搭零宿主 crate → 生成物 → `cargo test` 跑谱里的向量。
///
/// **默认跳过**：它会嵌套起一次 cargo（首次要编译 forge-isa-runtime/forge-isa-dsl 到独立
/// target 目录，几十秒），不适合塞进每次 `cargo test`。打开方式（与仓库其它重用例同风格）：
///
/// ```text
/// FORGE_ISA_TEST_E2E=1 cargo test -p forge-isa --test cli_tests -- --nocapture
/// ```
///
/// 本机 2026-09-23 实测：`test isa/riscv64.toml --json` ⇒ `{"vectors":67,…,"passed":295,
/// "failed":0,"ok":true}`（生成的用例数随部件变化——这里只有 encode/decode/asm）。
#[test]
fn test_subcommand_runs_spec_vectors_e2e() {
    if std::env::var("FORGE_ISA_TEST_E2E").as_deref() != Ok("1") {
        eprintln!("SKIP test_subcommand_runs_spec_vectors_e2e（设 FORGE_ISA_TEST_E2E=1 才跑）");
        return;
    }
    let out = run(&["test", &isa("riscv64.toml"), "--json"]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    assert!(out.stdout.contains("\"ok\":true"), "{}", out.stdout);
    assert!(out.stdout.contains("\"vectors\":67"), "{}", out.stdout);
    assert!(out.stdout.contains("\"failed\":0"), "{}", out.stdout);
    assert!(
        out.stdout.contains("isa-test"),
        "JSON 里应给出临时 crate 路径：{}",
        out.stdout
    );
}
