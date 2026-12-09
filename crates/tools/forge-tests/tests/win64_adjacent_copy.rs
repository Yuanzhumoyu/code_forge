//! 在真实 Win64 进程内分别验证 C 传值行为和调用点上的两个物理副本。
#![cfg(all(target_os = "windows", target_arch = "x86_64"))]
use code_forge::backend::{CompileOptions, CompileSession, x86};
use code_forge::ir::{self, DataLayout};
use code_forge::prelude::OptimizationLevel;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "common/win64_vector.rs"]
mod vector;

/// 整个流程保留中间产物与各阶段的退出码；若前一阶段失败，不将后续步骤计为执行。
fn run(d: &Path, tag: &str, tool: &Path, args: &[&str], expect: i32) -> Result<(), String> {
    let log = d.join(tag);
    let output = Command::new(tool)
        .args(args)
        .current_dir(d)
        .output()
        .map_err(|e| format!("{tool:?}: {e}"))?;
    fs::write(log.with_extension("stdout"), &output.stdout).unwrap();
    fs::write(log.with_extension("stderr"), &output.stderr).unwrap();
    fs::write(
        log.with_extension("command"),
        format!(
            "{tool:?} {args:?}\nexit={:?}; expected={expect}\n",
            output.status.code()
        ),
    )
    .unwrap();
    if output.status.code() != Some(expect) {
        return Err(format!(
            "{tag}: {:?}, expected {expect}; {:?}: {}",
            output.status.code(),
            d,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn link_run(d: &Path, caller: &str, receiver: &str, expect: i32) -> Result<(), String> {
    let tag = format!("{caller}-{receiver}");
    let file = format!("{tag}.exe");
    run(
        d,
        &format!("link-{tag}"),
        Path::new("lld-link"),
        &[
            "/entry:entry",
            "/subsystem:console",
            "/nodefaultlib",
            &format!("/out:{file}"),
            "ENTRY.obj",
            &format!("{caller}.obj"),
            &format!("{receiver}.obj"),
        ],
        0,
    )?;
    run(d, &format!("exec-{tag}"), &d.join(file), &[], expect)
}

/// 语法接受未定义的 SSA 名称并以 undef 表示。必须核实实际传入的是两个载入结果，
/// 不能仅以类型检查通过证明两个副本均来自入口参数，或让错误的夹具进入后端。
fn verify_caller_dataflow(m: &ir::Module, head: usize) -> Result<(), String> {
    use ir::Opcode;
    let f = m.get_function(m.find_function("forge").ok_or("无调用方")?);
    let b = f.dfg.block(f.entry_block.ok_or("调用方无入口")?);
    let ops: Vec<_> = b.inst_order.iter().map(|&i| f.dfg.inst_data(i)).collect();
    let loads: Vec<_> = ops.iter().filter(|i| i.opcode == Opcode::Load).collect();
    let calls: Vec<_> = ops.iter().filter(|i| i.opcode == Opcode::Call).collect();
    if b.param_values.len() != 3
        || loads.len() != 2
        || calls.len() != 1
        || calls[0].operands.len() != head + 3
    {
        return Err("调用形状不符".into());
    }
    for (i, load) in loads.iter().enumerate() {
        if load.operands.as_slice() != [b.param_values[i]]
            || load.results.len() != 1
            || calls[0].operands[head + i] != load.results[0]
        {
            return Err(format!("copy-input-{}", i + 1));
        }
    }
    if calls[0].operands[head + 2] != b.param_values[2] {
        return Err("tail-input".into());
    }
    Ok(())
}

fn prepare(d: &Path, head: usize, flag: &str, options: CompileOptions) -> Result<(), String> {
    fs::write(
        d.join("native.c"),
        include_str!("fixtures/win64-adjacent-copy.c"),
    )
    .unwrap();
    let prefix = format!("-DHEAD={head}");
    for role in [
        "ENTRY",
        "TYPED",
        "PHYSICAL",
        "EXPLICIT_COPIES",
        "BAD_SECOND",
        "ALIAS_SOURCE",
    ] {
        let role_flag = format!("-D{role}");
        let obj = format!("{role}.obj");
        let mut flags = vec![
            "--target=x86_64-pc-windows-msvc",
            "-std=c17",
            "-ffreestanding",
            "-fno-builtin",
            "-fno-stack-protector",
            "-Wall",
            "-Wextra",
            "-Werror",
            flag,
            &prefix,
            &role_flag,
        ];
        let mut object_flags = flags.clone();
        object_flags.extend(["-c", "native.c", "-o", &obj]);
        run(
            d,
            &format!("build-{role}"),
            Path::new("clang"),
            &object_flags,
            0,
        )?;
        if role == "TYPED" {
            flags.extend(["-S", "-emit-llvm", "native.c", "-o", "layout.ll"]);
            run(d, "layout", Path::new("clang"), &flags, 0)?;
        }
    }
    // 不能把 Clang 偶然分配到的栈地址当成对齐金标准；正反对照由独立 C 显式构造。
    for (caller, code) in [
        ("EXPLICIT_COPIES", 0),
        ("BAD_SECOND", 41),
        ("ALIAS_SOURCE", 44),
    ] {
        link_run(d, caller, "PHYSICAL", code)?;
    }
    let llvm = fs::read_to_string(d.join("layout.ll")).unwrap();
    let layout = llvm
        .lines()
        .find_map(|v| v.strip_prefix("target datalayout = \"")?.strip_suffix('"'))
        .ok_or("Clang 未输出目标布局")?;
    let target = forge_object::TargetConfig::from_object(&fs::read(d.join("TYPED.obj")).unwrap())
        .map_err(|e| e.to_string())?;
    // 结构本身而非指针进入直接调用；栈副本的位置、对齐和物化均由生产管线决定。
    let prefix_tys = vec!["i64"; head].join(", ");
    let prefix_args = [11, 22, 33][..head]
        .iter()
        .map(|v| format!("i64 {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!(
        "%A = type {{ [3 x i8] }}\n%B = type {{ [9 x i8] }}\ndeclare win64 i64 @native({prefix_tys}, %A, %B, i64)\ndefine win64 i64 @forge(ptr %a, ptr %b, i64 %tail) {{\nentry:\n %x = load %A, ptr %a\n %y = load %B, ptr %b\n %r = call win64 i64 @native({prefix_args}, %A %x, %B %y, i64 %tail)\n ret i64 %r\n}}\n"
    );
    fs::write(d.join("caller.ir"), &src).unwrap();
    let mut module = forge_ir_llvm_parser::parse_module(&src).map_err(|e| e.to_string())?;
    module.set_data_layout(DataLayout::parse(layout).map_err(|e| e.to_string())?);
    verify_caller_dataflow(&module, head)?;
    let compiled = CompileSession::for_module(x86::TargetMachine::new(), &module)
        .map_err(|e| e.to_string())?
        .with_options(options.with_object_target(Some(Arc::new(target.clone()))))
        .compile_module(&module)
        .map_err(|e| e.to_string())?;
    let f = compiled.function("forge").ok_or("无 Forge 调用者")?;
    assert_eq!(f.target.object_target().map(AsRef::as_ref), Some(&target));
    let mut deps = f.relocations.iter().filter_map(|r| match r.symbol {
        code_forge::SymbolRef::Function(id) => Some(id),
        _ => None,
    });
    assert_eq!(
        deps.next(),
        Some(module.find_function("native").ok_or("无 C 声明")?)
    );
    assert!(deps.all(|id| Some(id) == module.find_function("native")));
    let bytes = forge_object::write_module(&compiled, &[]).map_err(|e| e.to_string())?;
    assert_eq!(
        forge_object::TargetConfig::from_object(&bytes).unwrap(),
        target
    );
    fs::write(d.join("forge.obj"), bytes).unwrap();
    Ok(())
}

#[test]
fn win64_adjacent_indirect_copies() {
    // 调用者可提供本次 CI 的归档目录；本地执行仍写入 Cargo 分配的临时目录。
    let base = std::env::var_os("FORGE_WIN64_COPY_RESULT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_TARGET_TMPDIR").into());
    fs::create_dir_all(&base).unwrap();
    let root = base.join(format!(
        "wc-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    eprintln!("FORGE-WIN64-COPIES:{}", root.display());
    let mut rows = Vec::new();
    let mut diagnostics = Vec::new();
    for (level, flag, options) in [
        ("O0", "-O0", CompileOptions::off()),
        ("O2", "-O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for head in [2, 3] {
            let d = root.join(format!("{level}-prefix{head}"));
            fs::create_dir(&d).unwrap();
            let ready = prepare(&d, head, flag, options.clone());
            // 两种接收方链接同一份 Forge 对象；成功行只来自实际执行并正常退出的 PE。
            for receiver in ["TYPED", "PHYSICAL"] {
                rows.push(CaseResult::observe(
                    format!("{level}-prefix{head}-{receiver}"),
                    || {
                        ready.as_ref().unwrap();
                        link_run(&d, "forge", receiver, 0).unwrap();
                        Outcome::Executed
                    },
                ));
            }
            // 独立诊断失败不能阻止两个接收方调用；诊断仍是最终成功的必要条件。
            if ready.is_ok()
                && let Err(error) = run(
                    &d,
                    "disasm",
                    Path::new("llvm-objdump"),
                    &["-dr", "forge.obj"],
                    0,
                )
            {
                diagnostics.push(format!("{level}-prefix{head}: {error}"));
            }
        }
    }
    let report = MatrixReport::new("win64_adjacent_indirect_copies", rows).unwrap();
    let event = report.event_line().unwrap();
    fs::write(root.join("matrix.event"), format!("{event}\n")).unwrap();
    eprintln!("{event}");
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    assert_eq!(report.counts().executed, 8, "{report:?}");
}
