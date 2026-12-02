//! 小函数、大函数与菱形 CFG 共用测量入口，核对并发编译的字节和顺序。
//! 使用发行清单生成的机器构造器；跨 ISA 测量只编译，不建立新的宿主执行能力。

include!(concat!(env!("OUT_DIR"), "/machine_contracts.rs"));

use std::sync::{Arc, Barrier, Mutex};
use std::time::Instant;

use forge_codegen::{
    CompileContext, CompileExecutor, CompileOptions, CompileSession, ExecutionLimits, Parallelism,
    TargetMachine,
};
use forge_ir::{FunctionBuilder, FunctionSignature, IntCC, Module, TypeId};
use forge_opt::OptimizationLevel;

fn setting(name: &str, default: &str) -> String {
    match std::env::var(name) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => default.to_owned(),
        Err(error) => panic!("读取测量参数 {name} 失败：{error}"),
    }
}

fn workload<M: TargetMachine>(machine: &M, name: &str) -> Module {
    let (functions, rounds) = match name {
        "scalar" => (256, 32),
        "large" => (64, 128),
        "cfg" => (64, 16),
        _ => panic!("未知测量负载：{name}"),
    };
    let mut module = Module::new();
    // 算术始终是 i64；地址、栈槽与 ABI 载体必须从被测目标取布局，不能沿用默认 LP64。
    module.set_data_layout(super::compile_context::target_layout(machine));
    for index in 0..functions {
        let mut b = FunctionBuilder::new(
            format!("f{index}"),
            module.types.clone(),
            FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]),
        );
        let (_, params) = b.create_entry_block();
        let mut value = params[0];
        for round in 1..=rounds {
            let constant = b.const_int(round, TypeId::I64);
            if name == "cfg" {
                // 每轮分支依赖运行时输入，汇合值必须通过块参数传递，不能靠常量折叠
                // 把复杂 CFG 变成直线负载。创建带参数块会切换当前块，因此显式恢复。
                let current = b.current_block();
                let yes = b.create_block();
                let no = b.create_block();
                let (join, values) = b.create_block_with_tys(&[TypeId::I64]);
                b.switch_to_block(current);
                let condition = b.icmp(IntCC::Eq, value, constant);
                b.branch(condition, yes, &[], no, &[]);
                b.switch_to_block(yes);
                let added = b.iadd(value, constant);
                b.jump(join, &[added]);
                b.switch_to_block(no);
                let multiplied = b.imul(value, params[0]);
                let added = b.iadd(multiplied, constant);
                b.jump(join, &[added]);
                b.switch_to_block(join);
                value = values[0];
            } else {
                value = b.imul(value, params[0]);
                value = b.iadd(value, constant);
            }
        }
        b.ret(&[value]);
        module.add_function(b.finish().unwrap());
    }
    module
}

/// 进程间比较已逐件核对过的有序函数代码。计数与分界使用协议定宽，
/// 不依赖宿主 usize 或目标字节序，也不把重定位、调试信息等未比较的内容称作相同。
fn module_code_sha256(functions: &[Vec<u8>]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"forge-a13-module-code-v1\0");
    hash.update(u64::try_from(functions.len()).unwrap().to_le_bytes());
    for code in functions {
        hash.update(u64::try_from(code.len()).unwrap().to_le_bytes());
        hash.update(code);
    }
    format!("{:x}", hash.finalize())
}

#[test]
fn module_code_identity_includes_bytes_order_and_boundaries() {
    let input = [b"a".to_vec(), b"bc".to_vec()];
    let digest = module_code_sha256(&input);
    // Python hashlib 独立推导的固定向量；以下负例的总字节数全部相同。
    assert_eq!(
        digest,
        "62ab97feabe3c7f1fbd1d6c94394a10137ab386a5471995a2cea6fd194ad3512"
    );
    for different in [
        [b"b".to_vec(), b"bc".to_vec()],
        [b"bc".to_vec(), b"a".to_vec()],
        [b"ab".to_vec(), b"c".to_vec()],
    ] {
        assert_ne!(module_code_sha256(&different), digest);
    }
}

fn measure<M: TargetMachine>(
    machine: M,
    target: &str,
    name: &str,
    optimization: &str,
    workers: usize,
) {
    let executor = Arc::new(CompileExecutor::new(
        ExecutionLimits::new(workers, 256 * 1024 * 1024, 32 * 1024 * 1024).unwrap(),
    ));
    let options = match optimization {
        "off" => CompileOptions::off(),
        "O2" => CompileOptions::speed(OptimizationLevel::O2),
        _ => panic!("未知测量优化等级：{optimization}"),
    };
    let context = CompileContext::new(
        Arc::new(machine),
        options.with_parallel(Parallelism::Threads(usize::MAX)),
    )
    .with_executor(executor.clone());
    let module = workload(context.machine(), name);
    let session = CompileSession::from_context(Arc::new(context));
    // 计时前经公开单函数入口得到参照；并发结果必须逐件与参照字节一致。
    // OS 进程峰值包含输入、参照及结果的真实分配，不能当作函数工作集硬限额。
    let expected: Vec<_> = module
        .iter_functions()
        .map(|source| session.compile(source).unwrap().function.code)
        .collect();
    let functions = expected.len();
    let modules = 4;
    let barrier = Barrier::new(modules + 1);
    let latencies = Mutex::new(Vec::new());
    let started = Instant::now();
    std::thread::scope(|scope| {
        // 给并发提交者命名，便于进程峰值快照区分它们与执行器工作线程。
        // 模块数、barrier、任务预算与整进程上限不变。
        for submitter in 0..modules {
            std::thread::Builder::new()
                .name(format!("forge-submit-{submitter}"))
                .spawn_scoped(scope, || {
                    barrier.wait();
                    let started = Instant::now();
                    let compiled = session.compile_module(&module).unwrap();
                    assert_eq!(compiled.function_count(), functions);
                    for (index, (unit, expected)) in
                        compiled.iter_units().zip(&expected).enumerate()
                    {
                        assert_eq!(unit.name.as_str(), format!("f{index}"));
                        assert_eq!(&unit.artifact.function.code, expected);
                        assert!(!expected.is_empty());
                    }
                    latencies
                        .lock()
                        .unwrap()
                        .push(started.elapsed().as_secs_f64() * 1000.0);
                })
                .expect("无法启动测量提交线程");
        }
        barrier.wait();
    });
    let elapsed = started.elapsed().as_secs_f64();
    let stats = executor.stats();
    assert_eq!(stats.active, 0);
    assert!(stats.peak_active > 0 && stats.peak_active <= executor.limits().capacity());
    assert_eq!(stats.admitted, (modules + 1) * functions);
    let module_code_sha256 = module_code_sha256(&expected);
    let code_bytes: usize = expected.iter().map(Vec::len).sum::<usize>() * modules;
    let latencies = latencies.into_inner().unwrap();
    // 注册名来自发行清单，不假定它是 Rust 标识符或能无转义地写进 JSON。
    let target = serde_json::to_string(target).unwrap();
    println!(
        "EXECUTOR-MEASUREMENT={{\"version\":2,\"target\":{target},\"workload\":\"{name}\",\
         \"optimization\":\"{optimization}\",\"workers\":{workers},\"capacity\":{},\
         \"parallel\":{},\"modules\":{modules},\"functionsPerModule\":{functions},\
         \"functions\":{},\"codeBytes\":{code_bytes},\"moduleCodeSha256\":\"{module_code_sha256}\",\"elapsedSeconds\":{elapsed},\
         \"moduleLatenciesMs\":{latencies:?},\"peakActive\":{},\"activeAtEnd\":{},\
         \"admitted\":{},\"deterministic\":true}}",
        executor.limits().capacity(),
        cfg!(feature = "parallel"),
        modules * functions,
        stats.peak_active,
        stats.active,
        stats.admitted,
    );
}

type Trial = fn(&str, &str, usize);

fn catalog() -> impl IntoIterator<Item = (&'static str, Trial)> {
    macro_rules! trial {
        ($key:literal, $factory:path) => {
            (
                $key,
                (|workload, opt, workers| measure($factory(), $key, workload, opt, workers))
                    as Trial,
            )
        };
    }
    machine_catalog!(trial)
}

#[test]
fn shipped_measurement_targets() {
    let names: Vec<_> = catalog().into_iter().map(|(name, _)| name).collect();
    assert!(!names.is_empty());
    println!(
        "EXECUTOR-CATALOG={}",
        serde_json::to_string(&names).unwrap()
    );
}

/// 不必等长矩阵走到最后一个目标；先用相同负载的首个函数验证每个目标的串行参照入口。
#[test]
fn shipped_reference_compiles_with_its_own_layout() {
    fn check<M: TargetMachine>(machine: M) {
        let module = workload(&machine, "scalar");
        let layout = module.data_layout();
        assert_eq!(
            layout.pointer_size(0) * 8,
            u32::from(machine.isa_info().address_size())
        );
        assert_eq!(layout.endianness, machine.isa_info().endianness());
        let session = CompileSession::from_context(Arc::new(CompileContext::new(
            Arc::new(machine),
            CompileOptions::off(),
        )));
        let source = module.iter_functions().next().unwrap();
        let artifact = session.compile(source).unwrap();
        assert!(!artifact.function.code.is_empty());
        assert_eq!(artifact.signature.target.data_layout(), &layout);
    }
    macro_rules! verify {
        ($key:literal, $factory:path) => {{
            check($factory());
            $key
        }};
    }
    let targets = machine_catalog!(verify);
    assert!(!targets.is_empty());
}

pub fn run() {
    let workers = setting(
        "FORGE_EXECUTOR_BENCH_WORKERS",
        &ExecutionLimits::default().capacity().to_string(),
    )
    .parse()
    .expect("测量 worker 上限必须是正整数");
    let cases = catalog();
    let mut cases = cases.into_iter();
    let (_, trial) = match std::env::var("FORGE_EXECUTOR_BENCH_TARGET") {
        Ok(target) => cases
            .find(|(key, _)| *key == target)
            .expect("测量目标不在发行清单中"),
        Err(std::env::VarError::NotPresent) => cases.next().expect("发行清单没有目标机"),
        Err(error) => panic!("读取测量目标失败：{error}"),
    };
    trial(
        &setting("FORGE_EXECUTOR_BENCH_WORKLOAD", "scalar"),
        &setting("FORGE_EXECUTOR_BENCH_OPTIMIZATION", "off"),
        workers,
    );
}
