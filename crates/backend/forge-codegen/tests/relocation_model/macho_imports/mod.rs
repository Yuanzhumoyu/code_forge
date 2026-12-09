//! AArch64 Mach-O 的 PIC 数据引用：从真实目标对象取得配置，不要求宿主运行 dyld。
use forge_codegen::{CompileOptions, CompileSession, RelocationModel, arm64};
use forge_test_model::tools::llvm;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod native;
mod object_pairs;
use object_pairs::inspect_pairs;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

// 每条工具命令在自己的目录留档，重复运行不覆盖之前的失败。
fn run(dir: &Path, tool: &str, args: &[&str], label: &str, success: bool) -> Output {
    let program = llvm(tool);
    let output = Command::new(&program)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    fs::write(
        dir.join(format!("{label}.log")),
        format!(
            "{program:?} {args:?}\n{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
    .unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{label}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn aarch64_macho_pic_data_binds_the_external_provider() {
    let base = std::env::var_os("FORGE_MACHO_RESULT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).to_owned());
    let dir = base.join(format!(
        "macho-got-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("provider.c"),
        "unsigned long long FOREIGN_WORD = 0xdef001372468abc9ULL;\n",
    )
    .unwrap();
    let clang = ["--target=arm64-apple-macos11", "-ffreestanding", "-fPIC"];
    run(
        &dir,
        "clang",
        &[&clang[..], &["-c", "provider.c", "-o", "provider.o"]].concat(),
        "provider",
        true,
    );
    run(
        &dir,
        "clang",
        &[
            &clang[..],
            &["-S", "-emit-llvm", "provider.c", "-o", "layout.ll"],
        ]
        .concat(),
        "layout",
        true,
    );
    let bytes = fs::read(dir.join("provider.o")).unwrap();
    let target = forge_object::TargetConfig::from_object(&bytes).unwrap();
    assert_eq!(target.architecture(), object::Architecture::Aarch64);
    assert_eq!(target.format(), object::BinaryFormat::MachO);
    let layout = fs::read_to_string(dir.join("layout.ll")).unwrap();
    let layout = layout
        .lines()
        .find(|s| s.starts_with("target datalayout = "))
        .unwrap();
    let module =
        forge_ir_llvm_parser::parse_module(&format!("{layout}\n{}", include_str!("data.ll")))
            .unwrap();
    let common = [
        "-arch",
        "arm64",
        "-platform_version",
        "macos",
        "11",
        "11",
        "-dylib",
        "-no_adhoc_codesign",
        "-undefined",
        "error",
    ];
    run(
        &dir,
        "ld64.lld",
        &[
            &common[..],
            &[
                "-install_name",
                "@rpath/libprovider.dylib",
                "provider.o",
                "-o",
                "libprovider.dylib",
            ],
        ]
        .concat(),
        "link-provider",
        true,
    );
    for (level, options) in [
        ("O0", CompileOptions::off()),
        (
            "O2",
            CompileOptions::speed(forge_opt::OptimizationLevel::O2),
        ),
    ] {
        let product = CompileSession::new(arm64::TargetMachine::new())
            .with_options(
                options
                    .with_object_target(Some(Arc::new(target.clone())))
                    .with_relocation_model(RelocationModel::Pic),
            )
            .compile_module(&module)
            .unwrap();
        let bytes = forge_object::write_module(&product, &[]).unwrap();
        let obj = format!("forge-{level}.o");
        fs::write(dir.join(&obj), &bytes).unwrap();
        assert_eq!(
            forge_object::TargetConfig::from_object(&bytes).unwrap(),
            target
        );
        inspect_pairs(&bytes);
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        native::execute(&dir, level, &obj);
        let missing = format!("missing-{level}.dylib");
        let out = run(
            &dir,
            "ld64.lld",
            &[&common[..], &[&obj, "-o", &missing]].concat(),
            &format!("missing-{level}"),
            false,
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("undefined symbol: _FOREIGN_WORD")
                && !dir.join(&missing).exists()
        );
        for (mode, flag, inspect) in [
            ("classic", "-no_fixup_chains", "--bind"),
            ("chained", "-fixup_chains", "--dyld-info"),
        ] {
            let image = format!("{level}-{mode}.dylib");
            run(
                &dir,
                "ld64.lld",
                &[
                    &common[..],
                    &[flag, &obj, "libprovider.dylib", "-o", &image],
                ]
                .concat(),
                &format!("link-{level}-{mode}"),
                true,
            );
            let dump = run(
                &dir,
                "llvm-objdump",
                &["--macho", inspect, "--indirect-symbols", &image],
                &format!("bind-{level}-{mode}"),
                true,
            );
            let text = String::from_utf8(dump.stdout).unwrap();
            // 双重核对：dyld 绑定与间接符号表中的槽地址必须相同；仅有符号名并不够。
            let mut rows = text
                .lines()
                .map(|s| s.split_whitespace().collect::<Vec<_>>())
                .filter(|w| {
                    w.first() == Some(&"__DATA_CONST")
                        && w.get(1) == Some(&"__got")
                        && w.ends_with(&["libprovider", "_FOREIGN_WORD"])
                });
            let row = rows.next().unwrap();
            assert!(rows.next().is_none());
            if mode == "classic" {
                assert_eq!(&row[3..5], &["pointer", "0"]);
            } else {
                assert_eq!(&row[4..6], &["bind", "0x0"]);
            }
            let address = |s: &str| u64::from_str_radix(s.strip_prefix("0x").unwrap(), 16).unwrap();
            let slot = address(row[2]);
            assert!(
                text.lines()
                    .map(|s| s.split_whitespace().collect::<Vec<_>>())
                    .any(|w| w.len() == 3
                        && w[0].starts_with("0x")
                        && w[2] == "_FOREIGN_WORD"
                        && address(w[0]) == slot)
            );
        }
    }
}
