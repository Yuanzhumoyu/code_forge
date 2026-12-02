//! 外部汇编能力不登记名字即可接入；目标布局、编码对齐和执行器是独立契约。
use code_forge::backend::CompiledFunction;
use forge_test_model::Outcome;
use forge_tests::asm::{
    classify::{AsmTarget, ParseErr},
    exec::{self, AsmProgram, Channel},
    targets::{Adapter, AssemblyTarget},
};
use forge_tests::exec::executor::Executor;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn adapter(
    bits: u32,
    endian: &str,
    alignment: u32,
) -> Result<Adapter<code_forge::backend::x86::Assembler>, String> {
    use code_forge::backend::x86;
    let layout =
        code_forge::ir::DataLayout::parse(&format!("{endian}-p:{bits}:8-n8:16-S16")).unwrap();
    let target = forge_tests::exec::artifact::target("external-assembler-vendor", layout, &[8, 16]);
    Adapter::new(
        x86::Assembler,
        x86::could_be_instruction,
        |inst| {
            x86::encode(inst)
                .map(|bytes| bytes.to_vec())
                .map_err(|e| e.to_string())
        },
        |bytes| {
            let (inst, n) = x86::decode(bytes).ok_or_else(|| "decode failed".to_owned())?;
            if n != bytes.len() {
                return Err("trailing bytes".into());
            }
            Ok(x86::disassemble(&inst))
        },
        target,
        alignment,
    )
}

#[test]
fn explicit_layout_and_alignment_do_not_depend_on_backend_names() {
    // 这是契约传递测试，不执行故意采用不同布局的编码，不能当作该 ISA 的运行证据。
    for bits in [8, 16, 24, 32, 64] {
        for endian in ["e", "E"] {
            let target = adapter(bits, endian, 4).unwrap();
            assert_eq!(target.isa(), "external-assembler-vendor");
            assert_eq!(target.parse("ret").unwrap(), 1);
            assert!(target.could_be_instruction("ret"));
            let function = target.assemble("ret").unwrap();
            assert_eq!(function.target.pointer_bits(), bits);
            assert_eq!(
                function.target.endian(),
                if endian == "e" {
                    code_forge::ir::Endianness::Little
                } else {
                    code_forge::ir::Endianness::Big
                }
            );
            assert_eq!(function.alignment, 4);
            assert_eq!(function.code, [0xc3]);
            assert_eq!(target.disassemble(&function.code).unwrap(), "ret");
            assert!(target.assemble("").is_err());
            assert!(target.disassemble(&[0xc3, 0xc3]).is_err());
        }
    }
    assert!(adapter(16, "e", 0).is_err());
    assert!(adapter(16, "e", 3).is_err());
}

struct ObservedTarget {
    calls: Arc<AtomicUsize>,
}
impl AsmTarget for ObservedTarget {
    fn isa(&self) -> &str {
        "external-private"
    }
    fn parse(&self, _: &str) -> Result<usize, ParseErr> {
        Ok(1)
    }
    fn could_be_instruction(&self, _: &str) -> bool {
        true
    }
}
impl AssemblyTarget for ObservedTarget {
    fn assemble(&self, source: &str) -> Result<CompiledFunction, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if source == "invalid" {
            return Err("invalid input".into());
        }
        adapter(24, "E", 2)?.assemble("ret")
    }
    fn disassemble(&self, _: &[u8]) -> Result<String, String> {
        Ok("ret".into())
    }
}
struct ObservedExecutor {
    calls: Arc<AtomicUsize>,
    value: u64,
}
impl Executor for ObservedExecutor {
    fn name(&self) -> &str {
        "external-result-channel"
    }
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
        -10..=100
    }
    fn exec_code(&self, function: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
        assert_eq!(function.target.pointer_bits(), 24);
        assert_eq!(function.alignment, 2);
        assert_eq!(args, [40, 2]);
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.value)
    }
}
fn program(name: &str, source: &str, ret: u64) -> AsmProgram {
    AsmProgram {
        name: name.into(),
        src: source.into(),
        args: vec![40, 2],
        ret,
    }
}

#[test]
fn supplied_instances_control_execution_and_omissions() {
    let compiled = Arc::new(AtomicUsize::new(0));
    let executed = Arc::new(AtomicUsize::new(0));
    let target = ObservedTarget {
        calls: compiled.clone(),
    };
    let executor = ObservedExecutor {
        calls: executed.clone(),
        value: 42,
    };
    let cases = vec![
        program("ok", "valid", 42),
        program("bad", "invalid", 42),
        program("range", "valid", 101),
    ];
    let report = exec::run_suite(
        "unregistered24",
        &target,
        &Channel::Available(&executor),
        &cases,
    )
    .unwrap();
    assert_eq!(report.counts().executed, 1);
    assert_eq!(report.counts().failed, 1);
    assert_eq!(report.counts().unsupported, 1);
    assert_eq!(executed.load(Ordering::SeqCst), 1);
    let absent = exec::run_suite(
        "absent",
        &target,
        &Channel::Unavailable("missing tool"),
        &cases,
    )
    .unwrap();
    assert_eq!(absent.counts().unavailable, 2);
    assert_eq!(absent.counts().failed, 1, "缺工具不能掩盖汇编错误");
    assert_eq!(compiled.load(Ordering::SeqCst), 6);
    assert!(exec::run_suite("empty", &target, &Channel::Available(&executor), &[]).is_err());
    let duplicate = vec![cases[0].clone(), cases[0].clone()];
    assert!(
        exec::run_suite(
            "duplicate",
            &target,
            &Channel::Available(&executor),
            &duplicate
        )
        .is_err()
    );
    assert_eq!(compiled.load(Ordering::SeqCst), 6);
    let wrong = ObservedExecutor {
        calls: executed,
        value: 99,
    };
    assert!(matches!(
        exec::run_program(&target, &Channel::Available(&wrong), &cases[0]),
        Outcome::Failed { .. }
    ));
}

#[test]
fn missing_empty_or_ambiguous_corpus_is_rejected() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/asm-adapter-tests")
        .join(format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(exec::load_programs(&dir.join("missing")).is_err());
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(exec::load_programs(&empty).is_err());
    std::fs::write(dir.join("one.s"), "ret").unwrap();
    for expectation in [
        "args = 1\nret = 42\nret = 0",
        "args = 1\nargs = 2\nret = 42",
        "args = 1",
        "ret = 42\nunknown = 1",
    ] {
        std::fs::write(dir.join("one.expect"), expectation).unwrap();
        assert!(exec::load_programs(&dir).is_err(), "{expectation}");
    }
    std::fs::write(
        dir.join("one.expect"),
        "# ret = ignored\nargs = 40 2\nret = 42\n",
    )
    .unwrap();
    let programs = exec::load_programs(&dir).unwrap();
    assert_eq!(programs.len(), 1);
    assert_eq!(programs[0].args, [40, 2]);
    assert_eq!(programs[0].ret, 42);
}
