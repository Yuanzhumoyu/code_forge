//! `inspect`：单文件一站式检视降级前 IR、优化/分配后 VCode 与目标汇编机器码，
//! 避免人工拼接 `FORGE_TRACE_*` 与 `rustc -Zcodegen-backend` 命令行。
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::env::{self, Env, FlagSpec};

/// `cargo forge inspect` 参数。
#[derive(clap::Args, Debug, Clone)]
pub struct Args {
    /// 待检视的单个 Rust 源文件（.rs）
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// 仅追踪名称包含该子串的函数（映射到 FORGE_CODEGEN_TRACE_FILTER）
    #[arg(long = "fn", value_name = "NAME")]
    pub function: Option<String>,

    /// 目标三元组（缺省使用宿主目标）
    #[arg(long, value_name = "TRIPLE")]
    pub target: Option<String>,

    /// 优化级别（0/1/2/3/s/z，支持 O0/O1/O2/O3 别名，默认 0）
    #[arg(long, default_value = "0", value_name = "LEVEL")]
    pub opt: String,

    /// crate 类型（bin/lib/rlib，默认 lib，免去手写 main）
    #[arg(long, default_value = "lib", value_name = "TYPE")]
    pub crate_type: String,

    /// 输出降级/合法化 IR（未指定任何过滤开关时默认开启）
    #[arg(long)]
    pub ir: bool,

    /// 输出寄存器分配后的 VCode（未指定任何过滤开关时默认开启）
    #[arg(long)]
    pub vcode: bool,

    /// 输出目标汇编代码（未指定任何过滤开关时默认开启）
    #[arg(long)]
    pub asm: bool,
}

impl Args {
    fn stages(&self) -> (bool, bool, bool) {
        if !self.ir && !self.vcode && !self.asm {
            (true, true, true)
        } else {
            (self.ir, self.vcode, self.asm)
        }
    }
}

/// 规范化 `--opt` 参数：允许用户习惯写法 `O0`/`O1`/`O2`/`O3`/`Os`/`Oz`（大小写不敏感）。
pub(crate) fn normalize_opt_level(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix('O')
        .or_else(|| trimmed.strip_prefix('o'))
        && matches!(rest, "0" | "1" | "2" | "3" | "s" | "z")
    {
        return rest;
    }
    trimmed
}

/// 组装 `inspect` 调用的 `rustc` 命令，供实际执行与单元测试共用。
pub(crate) fn build_rustc_command(args: &Args, env: &Env, dll: &Path, obj_out: &Path) -> Command {
    let (want_ir, want_vcode, _want_asm) = args.stages();
    let sp = FlagSpec {
        backend_dll: dll,
        alloc: false,
        overflow_on: false,
        debuginfo: None,
        codegen_units: Some(1),
        threads: None,
    };
    let flags = env::rustflags_list(&sp);
    let mut cmd = Command::new("rustc");
    cmd.arg(&env.toolchain).args(&flags);
    cmd.arg("--edition").arg("2024");
    cmd.arg("--crate-type").arg(&args.crate_type);
    cmd.arg("-C").arg("panic=abort");
    cmd.arg("-C")
        .arg(format!("opt-level={}", normalize_opt_level(&args.opt)));
    if let Some(target) = &args.target {
        cmd.arg("--target").arg(target);
    }
    // 后端直接产出机器码对象文件（拒绝 `--emit=asm`），汇编展示经 objdump 反汇编真实 `.o` 产物。
    cmd.arg("--emit=obj").arg("-o").arg(obj_out);
    cmd.arg(&args.file);
    if want_ir {
        cmd.env("FORGE_TRACE_IR", "1");
    }
    if want_vcode {
        cmd.env("FORGE_TRACE_VCODE", "1");
    }
    if let Some(filter) = &args.function {
        cmd.env("FORGE_CODEGEN_TRACE_FILTER", filter);
    }
    cmd
}

/// 依次尝试 `llvm-objdump` 与 `objdump` 反汇编目标 `.o` 文件。
fn disassemble_object(obj_path: &Path) -> Result<String, String> {
    for tool in ["llvm-objdump", "objdump"] {
        let mut cmd = Command::new(tool);
        cmd.arg("-d").arg("--demangle").arg(obj_path);
        match cmd.output() {
            Ok(out) if out.status.success() => {
                return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                if !err.trim().is_empty() {
                    return Err(format!("{tool} 失败: {}", err.trim()));
                }
            }
            Err(_) => continue,
        }
    }
    Err("未在 PATH 中找到 `llvm-objdump` 或 `objdump`".to_string())
}

pub fn run(args: &Args, env: &Env, verbose: bool) -> anyhow::Result<i32> {
    if !args.file.is_file() {
        bail!("源文件不存在: {}", args.file.display());
    }
    let dll = match &env.backend_dll {
        Some(p) if p.is_file() => p.clone(),
        Some(p) => bail!(
            "backend dll 不存在: {}\n修复: 先执行 `cargo forge backend` 或 `cargo build -p forge-rustc`",
            p.display()
        ),
        None => bail!("未定位 forge backend dll，请使用 --backend-dll 或设置 FORGE_RUSTC_DLL"),
    };

    let (_, _, want_asm) = args.stages();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let out_path = std::env::temp_dir().join(format!(
        "cargo-forge-inspect-{}-{nonce}.o",
        std::process::id(),
    ));

    let mut cmd = build_rustc_command(args, env, &dll, &out_path);
    if verbose {
        eprintln!("inspect 命令: {cmd:?}");
    }
    let output = cmd.output().context("启动 rustc 进行 inspect 失败")?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&out_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "inspect 编译失败（exit {:?}）:\n{}",
            output.status.code(),
            stderr.trim()
        );
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        println!("=== IR / VCode Trace ===\n{}", stderr.trim());
    }
    let mut keep_obj = false;
    if want_asm && out_path.is_file() {
        match disassemble_object(&out_path) {
            Ok(asm) => {
                println!("=== Disassembly ===\n{}", asm.trim_end());
            }
            Err(reason) => {
                keep_obj = true;
                eprintln!(
                    "提示: 无法自动反汇编（{reason}），已保留对象文件供手工检查: {}",
                    out_path.display()
                );
            }
        }
    }
    if !keep_obj {
        let _ = std::fs::remove_file(&out_path);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_env() -> Env {
        Env {
            toolchain: "+nightly".to_string(),
            repo_root: None,
            backend_dll: Some(PathBuf::from("forge_rustc.dll")),
            wrapper_exe: None,
        }
    }

    #[test]
    fn inspect_defaults_enable_all_stages_and_filter_env() {
        let args = Args {
            file: PathBuf::from("demo.rs"),
            function: Some("add".to_string()),
            target: Some("aarch64-unknown-linux-gnu".to_string()),
            opt: "O2".to_string(),
            crate_type: "lib".to_string(),
            ir: false,
            vcode: false,
            asm: false,
        };
        assert_eq!(args.stages(), (true, true, true));
        let cmd = build_rustc_command(
            &args,
            &dummy_env(),
            Path::new("forge_rustc.dll"),
            Path::new("out.o"),
        );
        let argv: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(argv.contains(&"opt-level=2".to_string()));
        assert!(argv.contains(&"panic=abort".to_string()));
        assert!(argv.contains(&"--target".to_string()));
        assert!(argv.contains(&"aarch64-unknown-linux-gnu".to_string()));
        assert!(argv.contains(&"--emit=obj".to_string()));
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&("FORGE_TRACE_IR".into(), Some("1".into()))));
        assert!(envs.contains(&("FORGE_TRACE_VCODE".into(), Some("1".into()))));
        assert!(envs.contains(&("FORGE_CODEGEN_TRACE_FILTER".into(), Some("add".into()))));
    }

    #[test]
    fn inspect_explicit_ir_only_disables_asm_and_vcode() {
        let args = Args {
            file: PathBuf::from("demo.rs"),
            function: None,
            target: None,
            opt: "0".to_string(),
            crate_type: "bin".to_string(),
            ir: true,
            vcode: false,
            asm: false,
        };
        assert_eq!(args.stages(), (true, false, false));
        let cmd = build_rustc_command(
            &args,
            &dummy_env(),
            Path::new("forge_rustc.dll"),
            Path::new("out.o"),
        );
        let argv: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(argv.contains(&"--emit=obj".to_string()));
        let envs: Vec<String> = cmd
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(envs.contains(&"FORGE_TRACE_IR".to_string()));
        assert!(!envs.contains(&"FORGE_DUMP_VCODE".to_string()));
    }
}
