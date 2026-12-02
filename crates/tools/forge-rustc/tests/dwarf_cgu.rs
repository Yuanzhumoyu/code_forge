//! 真实 rustc 多 CGU 中的内部同名副本各自持有 DWARF，并由 LLVM 调用者链接执行。
use object_file::{Object, ObjectSection, ObjectSymbol};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn checked(label: &str, command: &mut Command, directory: &Path) -> String {
    // 编译器和系统链接器都在本次证据目录创建临时文件，避免依赖只读的全局临时目录。
    command
        .env("TMP", directory)
        .env("TEMP", directory)
        .env("TMPDIR", directory);
    let output = command.output().expect("启动多 CGU 验证工具");
    std::fs::write(directory.join(format!("{label}.stdout")), &output.stdout).unwrap();
    std::fs::write(directory.join(format!("{label}.stderr")), &output.stderr).unwrap();
    std::fs::write(
        directory.join(format!("{label}.command")),
        format!("{command:?}"),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{label}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn internal_function_copies_have_object_owned_dwarf_and_link_to_llvm_caller() {
    let Some(reader) = forge_test_model::tools::find_program("FORGE_OBJDUMP", "objdump") else {
        eprintln!("SKIP: dwarf_cgu requires GNU objdump; configure FORGE_OBJDUMP or PATH");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let backend = std::env::var_os("FORGE_DWARF_BACKEND")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.join("target/debug").join(format!(
                "{}forge_rustc{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
        });
    assert!(backend.is_file(), "build forge-rustc first");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = root.join(format!(
        "target/tmp/dwarf-cgu/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    checked(
        "reader-identity",
        Command::new(&reader).arg("--version"),
        &directory,
    );
    checked(
        "rustc-identity",
        Command::new("rustc").arg("-vV"),
        &directory,
    );
    let source = directory.join("lib.rs");
    std::fs::write(&source, include_str!("fixtures/dwarf_cgu/lib.rs")).unwrap();
    let mono = checked(
        "forge-compile",
        Command::new("rustc")
            .current_dir(&directory)
            .arg(&source)
            .args([
                "--crate-name=cgu_probe",
                "--crate-type=rlib",
                "--edition=2024",
                "-Cpanic=abort",
                "-Cdebuginfo=2",
                "-Ccodegen-units=16",
                "-Copt-level=0",
                "-Zmir-opt-level=1",
                "-Zprint-mono-items=yes",
            ])
            .arg(format!("-Zcodegen-backend={}", backend.display()))
            .arg("--out-dir")
            .arg(&directory),
        &directory,
    );
    assert!(
        mono.lines()
            .any(|line| line.contains("wrapping_add") && line.matches("[Internal]").count() >= 2),
        "rustc must actually partition internal copies across objects: {mono}"
    );
    let rlib = directory.join("libcgu_probe.rlib");
    let bytes = std::fs::read(&rlib).unwrap();
    let archive = object_file::read::archive::ArchiveFile::parse(bytes.as_slice()).unwrap();
    let mut copies = Vec::new();
    let mut data_uses = BTreeMap::<String, (usize, usize, usize, usize)>::new();
    let mut shared_data = None;
    for (index, member) in archive.members().enumerate() {
        let member = member.unwrap();
        let data = member.data(bytes.as_slice()).unwrap();
        let Ok(object) = object_file::File::parse(data) else {
            continue;
        };
        for symbol in object.symbols() {
            let Ok(name) = symbol.name() else { continue };
            if !name.starts_with("__forge_data_") {
                continue;
            }
            let entry = data_uses.entry(name.into()).or_default();
            entry.0 += usize::from(symbol.is_definition());
            entry.1 += usize::from(symbol.is_undefined());
            if let Some(index) = symbol.section_index() {
                let section = object.section_by_index(index).unwrap();
                let offset = (symbol.address() - section.address()) as usize;
                let contents = section.data().unwrap();
                if contents.get(offset..offset + 26) == Some(b"same-promoted-debug-object") {
                    shared_data = Some(name.to_string());
                }
            }
        }
        for section in object.sections() {
            let debug = section.name().unwrap_or_default().starts_with(".debug_");
            for (_, relocation) in section.relocations() {
                if let object_file::RelocationTarget::Symbol(index) = relocation.target() {
                    let symbol = object.symbol_by_index(index).unwrap();
                    if let Ok(name) = symbol.name()
                        && name.starts_with("__forge_data_")
                    {
                        let entry = data_uses.entry(name.into()).or_default();
                        if debug {
                            entry.2 += 1;
                        } else {
                            entry.3 += 1;
                        }
                    }
                }
            }
        }
        let symbols: Vec<_> = object
            .symbols()
            .filter(|symbol| symbol.is_definition())
            .filter_map(|symbol| symbol.name().ok())
            .filter(|name| name.contains("wrapping_add"))
            .collect();
        if symbols.is_empty() {
            continue;
        }
        assert!(object.section_by_name(".debug_info").is_some());
        assert!(object.section_by_name(".debug_line").is_some());
        let path = directory.join(format!("member-{index}.o"));
        std::fs::write(&path, data).unwrap();
        let info = checked(
            &format!("member-{index}-dwarf"),
            Command::new(&reader).arg("--dwarf=info").arg(&path),
            &directory,
        );
        for symbol in symbols {
            // 读取器必须在当前对象找到唯一子程序及正的代码范围；不以全局同名符号去重。
            let marker = format!("DW_AT_name        : {symbol}");
            assert_eq!(info.matches(&marker).count(), 1);
            let block = info.split_once(&marker).unwrap().1;
            let extent = block
                .lines()
                .find(|line| line.contains("DW_AT_high_pc"))
                .unwrap()
                .split_once(':')
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap();
            let size = extent
                .strip_prefix("0x")
                .map_or_else(|| extent.parse::<u64>(), |hex| u64::from_str_radix(hex, 16))
                .unwrap();
            assert!(size > 0);
            copies.push(symbol.to_string());
        }
    }
    assert!(copies.len() >= 2 && copies.iter().all(|name| name == &copies[0]));
    let shared = &data_uses[&shared_data.expect("真实 promoted 数据必须交付")];
    // 同一分配只有一个定义，各引用对象保留声明；确实只有 DWARF 引用，
    // 防止机器重定位顺便建声明后让调试数据根的缺口被测试掩盖。
    assert!(
        shared.0 == 1 && shared.1 >= 1 && shared.2 >= 2 && shared.3 == 0,
        "{data_uses:?}"
    );
    let std_source = directory.join("stdlib.rs");
    std::fs::write(&std_source, include_str!("fixtures/dwarf_cgu/stdlib.rs")).unwrap();
    checked(
        "stdlib-compile",
        Command::new("rustc")
            .current_dir(&directory)
            .arg(&std_source)
            .args([
                "--crate-name=cgu_std",
                "--crate-type=rlib",
                "--edition=2024",
                "-Cpanic=abort",
                "-Cdebuginfo=2",
                "-Ccodegen-units=16",
                "-Copt-level=0",
            ])
            .arg(format!("-Zcodegen-backend={}", backend.display()))
            .arg("--out-dir")
            .arg(&directory),
        &directory,
    );
    // 最终链接与实际调用是另一条证据，避免只验证可读的对象却漏掉局部符号链接属性。
    let caller = directory.join("caller.rs");
    std::fs::write(&caller, "fn main() { assert_eq!(cgu_probe::alpha::alpha(5), 16); assert_eq!(cgu_probe::beta::beta(5), 42); assert_eq!(cgu_std::once_value(), 42); assert_eq!(cgu_std::once_value(), 42); assert_eq!(cgu_std::io_error(), 5); println!(\"CGU_DWARF_OK\"); }").unwrap();
    let executable = directory.join(format!("caller{}", std::env::consts::EXE_SUFFIX));
    checked(
        "llvm-caller",
        Command::new("rustc")
            .arg(&caller)
            .args(["--edition=2024", "-Cpanic=abort"])
            .arg("--extern")
            .arg(format!("cgu_probe={}", rlib.display()))
            .arg("--extern")
            .arg(format!(
                "cgu_std={}",
                directory.join("libcgu_std.rlib").display()
            ))
            .arg("-o")
            .arg(&executable),
        &directory,
    );
    assert!(
        checked("execution", &mut Command::new(&executable), &directory).contains("CGU_DWARF_OK")
    );
    eprintln!(
        "dwarf-cgu: {} independent copies Executed; evidence={}",
        copies.len(),
        directory.display()
    );
}
