use forge_test_model::tools::llvm;
use object::{Object, ObjectSection, ObjectSymbol};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn directory(tag: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/macho-composition")
        .join(format!("{}-{nonce}-{tag}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

pub fn run(root: &Path, tool: &str, arguments: &[&str], log: &str) {
    let executable = llvm(tool);
    let output = Command::new(&executable)
        .args(arguments)
        .current_dir(root)
        .output()
        .unwrap();
    std::fs::write(
        root.join(log),
        format!(
            "{executable:?} {arguments:?}\n{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{tool}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn assemble(root: &Path, triple: &str, name: &str, source: &str) -> Vec<u8> {
    std::fs::write(root.join(format!("{name}.s")), source).unwrap();
    run(
        root,
        "clang",
        &[
            "-target",
            triple,
            "-c",
            &format!("{name}.s"),
            "-o",
            &format!("{name}.o"),
        ],
        &format!("{name}-assembly.log"),
    );
    run(
        root,
        "llvm-readobj",
        &[
            "--sections",
            "--symbols",
            "--relocations",
            &format!("{name}.o"),
        ],
        &format!("{name}-object.log"),
    );
    std::fs::read(root.join(format!("{name}.o"))).unwrap()
}

pub fn address(file: &object::File<'_>, name: &str) -> u64 {
    file.symbols()
        .find(|s| s.name().unwrap() == name)
        .unwrap()
        .address()
}

pub fn bytes_at<'a>(file: &'a object::File<'a>, address: u64, width: usize) -> &'a [u8] {
    let section = file
        .sections()
        .find(|s| s.address() <= address && address - s.address() < s.size())
        .unwrap();
    let offset = usize::try_from(address - section.address()).unwrap();
    &section.data().unwrap()[offset..offset + width]
}

pub fn linked(root: &Path, arch: &str, name: &str, objects: &[&str]) -> Vec<u8> {
    let mut args = vec![
        "-arch",
        arch,
        "-platform_version",
        "macos",
        "11.0",
        "11.0",
        "-e",
        "_caller",
        "-no_uuid",
        "-o",
        name,
    ];
    args.extend(objects);
    run(root, "ld64.lld", &args, &format!("{name}-link.log"));
    run(
        root,
        "llvm-objdump",
        &["--macho", "--private-headers", "--full-contents", name],
        &format!("{name}-image.log"),
    );
    std::fs::read(root.join(name)).unwrap()
}
