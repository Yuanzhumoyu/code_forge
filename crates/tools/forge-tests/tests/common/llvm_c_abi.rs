//! 独立 Clang C ABI 两侧；链接保留完整代码、常量和实际调用指令。
use code_forge::backend::{CompiledFunction, CompiledModule};
// 所有 ABI 对照共用 FORGE_LLVM_BIN／PATH 解析，改变夹具工作目录前先确定工具路径。
use forge_test_model::tools::llvm as tool;
use object::{Object as _, ObjectSection as _, ObjectSegment as _, ObjectSymbol as _};
use std::path::Path;
use std::process::Command;

#[path = "macho_image.rs"]
mod macho_image;

fn run(directory: &Path, name: &str, args: &[&str]) -> String {
    let output = Command::new(tool(name))
        .args(args)
        .current_dir(directory)
        .output()
        .expect("启动独立 Clang ABI 工具");
    // 身份探测、编译与启动壳会再次调用同一工具；每次输出都保留，不能覆盖失败或原对象日志。
    let mut log = directory.join(format!("{name}.log"));
    let mut ordinal = 1;
    while log.exists() {
        log = directory.join(format!("{name}-{ordinal}.log"));
        ordinal += 1;
    }
    std::fs::write(
        log,
        format!(
            "command: {name} {args:?}\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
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

pub struct Image {
    pub bytes: Vec<u8>,
    pub entry: usize,
    pub alignment: u32,
    pub directory: std::path::PathBuf,
}

impl Image {
    /// 独立GNU消费者分别读取可重定位对象和链接后的帧段，核对真实符号范围和完整FDE解析。
    /// 执行器中的机器码仍由原运行矩阵验证，不能把这一读取步骤计作实际栈展开。
    #[allow(dead_code)]
    pub fn verify_frame(&self, function: &CompiledFunction) {
        let reader = forge_test_model::tools::find_program("FORGE_OBJDUMP", "objdump")
            .expect("帧消费验收需要FORGE_OBJDUMP或PATH中的GNU objdump");
        for name in ["forge.o", "image.elf"] {
            let bytes = std::fs::read(self.directory.join(name)).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let frame = file
                .section_by_name(".debug_frame")
                .expect("实际对象必须保留帧段");
            let data = frame.data().unwrap();
            assert_eq!(data[10], (function.target.pointer_bits() / 8) as u8);
            let output = Command::new(&reader)
                .args(["--dwarf=frames", name])
                .current_dir(&self.directory)
                .output()
                .expect("启动独立GNU帧消费者");
            std::fs::write(
                self.directory.join(format!("{name}-frames.log")),
                format!(
                    "command: {} --dwarf=frames {name}\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
                    reader.display(),
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "帧消费者失败：{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.stderr.is_empty(),
                "帧消费者存在诊断：{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let text = String::from_utf8(output.stdout).unwrap();
            // 链接器也可能保留调用壳的 .eh_frame；只核对本次对象提交的 .debug_frame。
            let frame_text = text
                .split_once("Contents of the .debug_frame section:")
                .expect("GNU消费者必须解析.debug_frame")
                .1
                .split("Contents of the ")
                .next()
                .unwrap();
            let records: Vec<_> = frame_text
                .lines()
                .filter_map(|line| line.split_once(" FDE "))
                .collect();
            assert_eq!(records.len(), 1, "本夹具恰有一个Forge函数定义");
            let (_, record) = records[0];
            let range = record.split_once(" pc=").unwrap().1.trim();
            let (start, end) = range.split_once("..").unwrap();
            let start = u64::from_str_radix(start, 16).unwrap();
            let end = u64::from_str_radix(end, 16).unwrap();
            let symbol = file
                .symbols()
                .find(|symbol| symbol.name() == Ok("forge"))
                .unwrap();
            assert_eq!(start, symbol.address(), "FDE地址必须绑定本次真实符号");
            assert_eq!(
                end - start,
                function.code.len() as u64,
                "FDE必须覆盖真实代码长度"
            );
            assert!(frame_text.lines().any(|line| {
                line.trim()
                    .strip_prefix("Version:")
                    .is_some_and(|version| version.trim() == "4")
            }));
        }
        std::fs::write(
            self.directory.join("frame-acceptance.txt"),
            format!(
                "accepted=true\npointerBits={}\ncodeBytes={}\nobjects=forge.o,image.elf\n",
                function.target.pointer_bits(),
                function.code.len()
            ),
        )
        .unwrap();
        println!("FORGE-CFI-CONSUMER:{}", self.directory.display());
    }

    /// 裸机壳由独立 Clang 编码并链接成 ELF32；保留正式对象链接后的整份映像。
    #[allow(dead_code)]
    pub fn rv32_elf(&self) -> Vec<u8> {
        assert_eq!(self.entry, 0, "启动壳调用映像的真实入口");
        assert_eq!(
            std::fs::read(self.directory.join("image.bin")).unwrap(),
            self.bytes
        );
        assert!(self.alignment.is_power_of_two());
        std::fs::write(
            self.directory.join("boot.S"),
            include_str!("../fixtures/rv32-entry.S").replace(
                ".balign 16\nguest_entry:",
                &format!(".balign {}\nguest_entry:", self.alignment),
            ),
        )
        .unwrap();
        std::fs::write(self.directory.join("boot.ld"), "ENTRY(_start) SECTIONS { . = 0x80000000; .text : { *(.text.boot) } .data : { *(.data) } .bss : { *(.bss) } /DISCARD/ : { *(.riscv.attributes) *(.comment) } }").unwrap();
        run(
            &self.directory,
            "clang",
            &[
                "-target",
                "riscv32-unknown-none-elf",
                "-march=rv32imafd",
                "-mabi=ilp32d",
                "-c",
                "boot.S",
                "-o",
                "boot.o",
            ],
        );
        run(
            &self.directory,
            "ld.lld",
            &["-T", "boot.ld", "--no-relax", "boot.o", "-o", "boot.elf"],
        );
        run(&self.directory, "llvm-objdump", &["-d", "boot.elf"]);
        std::fs::read(self.directory.join("boot.elf")).unwrap()
    }
    /// 整个已链接映像按已核对的装载约束平移，入口前的代码与常量也必须保留。
    #[allow(dead_code)]
    pub fn into_function(self, source: &CompiledFunction) -> CompiledFunction {
        assert_eq!(self.entry, 0, "客体入口不能截掉映像前缀");
        CompiledFunction {
            code_size: self.bytes.len(),
            code: self.bytes,
            alignment: self.alignment,
            relocations: vec![],
            line_entries: vec![],
            cfi: None,
            stack_objects: vec![],
            target: source.target.clone(),
        }
    }
}

pub fn build(
    tag: &str,
    triple: &str,
    source: (&str, &str),
    compiler_flags: &[&str],
    compile: impl FnOnce(forge_object::TargetConfig, code_forge::ir::DataLayout) -> CompiledModule,
) -> (CompiledFunction, Image) {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/clang-abi")
        .join(format!("{}-{nonce}-{tag}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    // 启动工具前消除父目录分量，避免重复路径超过平台工作目录的长度限制。
    let directory = directory.canonicalize().unwrap();
    let (source_name, source) = source;
    std::fs::write(directory.join(source_name), source).unwrap();
    std::fs::write(
        directory.join("image.ld"),
        "SECTIONS { . = 0; .text : { *(.text.entry) *(.text*) *(.rodata*) } .unmapped : { *(.got*) *(.data*) *(.bss*) } ASSERT(SIZEOF(.unmapped) == 0, \"standalone ABI image requires GOT/data relocation\") /DISCARD/ : { *(.eh_frame*) *(.comment*) *(.note*) } }",
    )
    .unwrap();
    std::fs::write(
        directory.join("clang-identity.txt"),
        run(&directory, "clang", &["--version"]),
    )
    .unwrap();
    let mut target_arguments = vec![
        "-target",
        triple,
        "-O2",
        "-ffreestanding",
        "-fno-stack-protector",
        "-fno-unwind-tables",
        "-fno-asynchronous-unwind-tables",
        "-fno-addrsig",
        "-ffunction-sections",
        "-fPIC",
    ];
    target_arguments.extend_from_slice(compiler_flags);
    let mut arguments = target_arguments.clone();
    arguments.extend_from_slice(&["-c", source_name, "-o", "native.o"]);
    run(&directory, "clang", &arguments);
    let mut layout_arguments = target_arguments;
    // 同一 Clang 目标／ABI 参数输出 LLVM 的权威 DataLayout；对象头只说明容器，
    // 不能从 ELF32 猜整数、浮点或聚合对齐。原输入与布局输出使用不同文件。
    layout_arguments.extend_from_slice(&[
        "-S",
        "-emit-llvm",
        source_name,
        "-o",
        "native-layout.ll",
    ]);
    run(&directory, "clang", &layout_arguments);
    let layout_ir = std::fs::read_to_string(directory.join("native-layout.ll")).unwrap();
    let layout = layout_ir
        .lines()
        .find_map(|line| {
            line.strip_prefix("target datalayout = \"")
                .and_then(|line| line.strip_suffix('"'))
        })
        .expect("Clang 必须输出目标布局");
    let layout = code_forge::ir::DataLayout::parse(layout).unwrap();
    // Clang 的实际对象给出格式、架构、端序和 ABI 标志；输入在编译前绑定该目标。
    // 不从 triple 字符串维护第二份架构表，也不在导出时替换产物的捕获目标。
    let native = std::fs::read(directory.join("native.o")).unwrap();
    let target = forge_object::TargetConfig::from_object(&native).unwrap();
    let compiled = compile(target.clone(), layout);
    let forge = compiled.function("forge").unwrap();
    assert_eq!(
        forge.target.object_target().map(AsRef::as_ref),
        Some(&target)
    );
    let object = forge_object::write_module(&compiled, &[]).unwrap();
    assert_eq!(
        forge_object::TargetConfig::from_object(&object).unwrap(),
        target
    );
    std::fs::write(directory.join("forge.bin"), &forge.code).unwrap();
    std::fs::write(directory.join("forge.o"), object).unwrap();
    if target.format() == object::BinaryFormat::MachO {
        let (image, offset) = macho_image::link(&directory, &target);
        verify_code(forge, &image.bytes, offset);
        return (forge.clone(), image);
    }
    assert_eq!(target.format(), object::BinaryFormat::Elf);
    run(
        &directory,
        "ld.lld",
        &[
            "-T",
            "image.ld",
            "-e",
            "entry",
            "--no-relax",
            "native.o",
            "forge.o",
            "-o",
            "image.elf",
        ],
    );
    run(
        &directory,
        "llvm-objcopy",
        &[
            "-O",
            "binary",
            "--only-section=.text",
            "image.elf",
            "image.bin",
        ],
    );
    run(&directory, "llvm-objdump", &["-d", "image.elf"]);
    let symbols = run(
        &directory,
        "llvm-nm",
        &["--defined-only", "--numeric-sort", "image.elf"],
    );
    let symbol = |name: &str| {
        let line = symbols
            .lines()
            .find(|line| line.split_whitespace().last() == Some(name))
            .unwrap();
        usize::from_str_radix(line.split_whitespace().next().unwrap(), 16).unwrap()
    };
    let bytes = std::fs::read(directory.join("image.bin")).unwrap();
    let elf = std::fs::read(directory.join("image.elf")).unwrap();
    let file = object::File::parse(elf.as_slice()).unwrap();
    let alignment = file
        .segments()
        .map(|segment| segment.align())
        .max()
        .unwrap();
    assert!(alignment.is_power_of_two());
    let alignment = u32::try_from(alignment).expect("执行器可表示 ELF 装载对齐");
    let offset = symbol("forge");
    verify_code(forge, &bytes, offset);
    let image = Image {
        bytes,
        entry: symbol("entry"),
        alignment,
        directory,
    };
    (forge.clone(), image)
}

fn verify_code(forge: &CompiledFunction, bytes: &[u8], offset: usize) {
    assert!(
        offset + forge.code.len() <= bytes.len(),
        "链接必须保留 Forge 完整长度"
    );
    // 链接器只允许改真实重定位字段；每个普通指令和常量必须逐字节保留。
    for (index, original) in forge.code.iter().enumerate() {
        if !forge.relocations.iter().any(|relocation| {
            (relocation.offset..relocation.offset + relocation.kind.width_bytes() as usize)
                .contains(&index)
        }) {
            assert_eq!(
                bytes[offset + index],
                *original,
                "Forge 非重定位字节 {index}"
            );
        }
    }
}
