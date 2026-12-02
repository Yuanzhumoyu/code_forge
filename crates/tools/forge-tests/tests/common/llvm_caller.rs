//! 独立 LLVM 汇编调用者。所有输入、命令输出、链接字节与反汇编保存在测试目录。
use forge_test_model::tools::llvm as tool;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

pub fn available() -> Result<(), String> {
    for name in ["clang", "ld.lld", "llvm-objcopy", "llvm-objdump", "llvm-nm"] {
        let Some(path) = forge_test_model::tools::find_llvm(name) else {
            return Err(format!(
                "independent LLVM caller requires {name}; set FORGE_LLVM_BIN or PATH"
            ));
        };
        if !Command::new(path)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            return Err(format!("independent LLVM caller requires {name}"));
        }
    }
    Ok(())
}

fn run(directory: &Path, name: &str, args: &[&str]) -> String {
    let output = Command::new(tool(name))
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    std::fs::write(
        directory.join(format!("{name}.log")),
        format!(
            "command: {name} {args:?}\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

pub struct Caller {
    pub code: Vec<u8>,
    pub symbols: BTreeMap<String, usize>,
}

pub fn assemble(tag: &str, triple: &str, assembly: &str) -> Caller {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/golden-contracts")
        .join(std::process::id().to_string())
        .join(tag);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("caller.s"), assembly).unwrap();
    let mut args = vec!["-target", triple, "-c", "caller.s", "-o", "caller.o"];
    if triple.starts_with("riscv64") {
        args.extend(["-march=rv64imafd", "-mabi=lp64d"]);
    }
    run(&directory, "clang", &args);
    run(
        &directory,
        "ld.lld",
        &[
            "-Ttext=0",
            "-e",
            "_start",
            "--no-relax",
            "caller.o",
            "-o",
            "caller.elf",
        ],
    );
    run(
        &directory,
        "llvm-objcopy",
        &[
            "-O",
            "binary",
            "--only-section=.text",
            "caller.elf",
            "caller.bin",
        ],
    );
    run(&directory, "llvm-objdump", &["-d", "caller.elf"]);
    let symbols = run(
        &directory,
        "llvm-nm",
        &["--defined-only", "--numeric-sort", "caller.elf"],
    )
    .lines()
    .map(|line| {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        assert_eq!(fields.len(), 3, "symbol record: {line}");
        (
            fields[2].to_owned(),
            usize::from_str_radix(fields[0], 16).unwrap(),
        )
    })
    .collect();
    Caller {
        code: std::fs::read(directory.join("caller.bin")).unwrap(),
        symbols,
    }
}

pub fn bytes(code: &[u8]) -> String {
    code.iter().map(u8::to_string).collect::<Vec<_>>().join(",")
}

impl Caller {
    pub fn assert_callee(&self, name: &str, expected: &[u8]) {
        let offset = self.symbols[name];
        assert_eq!(&self.code[offset..offset + expected.len()], expected);
    }
}
