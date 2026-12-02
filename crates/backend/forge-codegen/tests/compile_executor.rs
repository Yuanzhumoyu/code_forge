//! 大模块、多模块、宿主调度与失败后的资源回收，均经过公开编译入口。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use forge_codegen::{
    CancellationToken, CompileContext, CompileExecutor, CompileOptions, CompileScheduler,
    CompileSession, ExecutionLimits, Parallelism,
};
use forge_ir::{FunctionBuilder, FunctionSignature, InstFlags, Module, Opcode, TypeId};

#[path = "common/compile_context.rs"]
mod compile_context;

#[path = "common/executor_machine.rs"]
mod executor_machine;

#[path = "common/executor_measurement.rs"]
mod executor_measurement;

fn module(count: usize, failures: &[usize]) -> Module {
    let mut module = Module::new();
    for index in 0..count {
        let mut b = FunctionBuilder::new(
            format!("f{index}"),
            module.types.clone(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        b.create_block_here();
        if failures.contains(&index) {
            b.emit1(
                Opcode::LandingPad,
                vec![],
                vec![],
                TypeId::I64,
                InstFlags::NONE,
            );
        }
        let value = b.const_int(42i64, TypeId::I64);
        b.ret(&[value]);
        module.add_function(b.finish().unwrap());
    }
    module
}

fn session(
    executor: Arc<CompileExecutor>,
    cancel: CancellationToken,
) -> CompileSession<forge_codegen::x86::TargetMachine> {
    let context = CompileContext::new(
        Arc::new(forge_codegen::x86::TargetMachine::new()),
        CompileOptions::off().with_parallel(Parallelism::Threads(usize::MAX)),
    )
    .with_executor(executor)
    .with_cancellation(cancel);
    CompileSession::from_context(Arc::new(context))
}

#[test]
fn concurrent_modules_and_direct_functions_share_budget_and_order() {
    let executor = Arc::new(CompileExecutor::new(
        ExecutionLimits::new(32, 3 * 1024, 1024).unwrap(),
    ));
    let session = session(executor.clone(), CancellationToken::new());
    let module = module(1024, &[]);
    let source = module.iter_functions().next().unwrap();
    let expected = session.compile(source).unwrap().function.code;
    let start = Instant::now();
    let latencies = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let start = Instant::now();
                let compiled = session.compile_module(&module).unwrap();
                assert_eq!(compiled.function_count(), 1024);
                for (index, unit) in compiled.iter_units().enumerate() {
                    assert_eq!(unit.name.as_str(), format!("f{index}"));
                    assert_eq!(unit.artifact.function.code, expected);
                }
                latencies.lock().unwrap().push(start.elapsed());
            });
        }
        scope.spawn(|| {
            for _ in 0..64 {
                assert_eq!(session.compile(source).unwrap().function.code, expected);
            }
        });
    });
    let stats = executor.stats();
    assert_eq!(stats.active, 0);
    assert!(stats.peak_active <= 3);
    assert_eq!(stats.admitted, 4 * 1024 + 64 + 1);
    println!(
        "functions=4160 elapsed_ms={} module_tail_ms={} peak_active={}",
        start.elapsed().as_millis(),
        latencies
            .into_inner()
            .unwrap()
            .iter()
            .max()
            .unwrap()
            .as_millis(),
        stats.peak_active
    );
}

#[test]
fn failure_is_ordered_and_budget_can_be_reused() {
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(3, 3, 1).unwrap()));
    let session = session(executor.clone(), CancellationToken::new());
    let bad = module(256, &[1, 2, 20]);
    for _ in 0..8 {
        let error = session.compile_module(&bad).err().unwrap();
        assert_eq!(error.function(), Some("f1"));
        assert_eq!(error.gap_id().as_deref(), Some("EXCEPTION_LANDINGPAD"));
        assert_eq!(executor.stats().active, 0);
    }
    // 失败只结束这次模块编排，不取消同上下文的其他独立调用。
    assert_eq!(
        session
            .compile_module(&module(16, &[]))
            .unwrap()
            .function_count(),
        16
    );
    assert!(
        executor.stats().admitted < 8 * 256,
        "失败后不应编译整份剩余模块"
    );
}

#[test]
fn cancelled_request_produces_no_partial_module_and_new_request_runs() {
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(2, 2, 1).unwrap()));
    let cancel = CancellationToken::new();
    let cancelled = session(executor.clone(), cancel.clone());
    cancel.cancel();
    let module = module(32, &[]);
    assert!(cancelled.compile_module(&module).is_err());
    assert!(
        cancelled
            .compile(module.iter_functions().next().unwrap())
            .is_err()
    );
    assert_eq!(executor.stats().admitted, 0);
    let new_request = session(executor.clone(), CancellationToken::new());
    assert_eq!(
        new_request
            .compile_module(&module)
            .unwrap()
            .function_count(),
        32
    );
    assert_eq!(executor.stats().active, 0);
}

struct HostScheduler(Mutex<Vec<std::thread::ThreadId>>);
impl CompileScheduler for HostScheduler {
    fn run(&self, lanes: usize, task: &(dyn Fn(usize) + Sync)) -> Result<(), String> {
        // 模拟必须保留宿主 TLS 的调度器：在当前线程执行，允许比请求上限少用线程。
        self.0.lock().unwrap().push(std::thread::current().id());
        for lane in (0..lanes).rev() {
            task(lane);
        }
        Ok(())
    }
}

#[test]
fn host_scheduler_preserves_calling_thread_context() {
    let scheduler = Arc::new(HostScheduler(Mutex::new(Vec::new())));
    let executor = Arc::new(CompileExecutor::with_scheduler(
        ExecutionLimits::new(3, 3, 1).unwrap(),
        scheduler.clone(),
    ));
    let session = session(executor, CancellationToken::new());
    session.compile_module(&module(32, &[])).unwrap();
    assert_eq!(*scheduler.0.lock().unwrap(), [std::thread::current().id()]);
}

struct FailingScheduler;
impl CompileScheduler for FailingScheduler {
    fn run(&self, _: usize, _: &(dyn Fn(usize) + Sync)) -> Result<(), String> {
        Err("host queue closed".into())
    }
}

#[test]
fn host_scheduler_failure_is_an_error_without_admitted_work() {
    let executor = Arc::new(CompileExecutor::with_scheduler(
        ExecutionLimits::new(2, 2, 1).unwrap(),
        Arc::new(FailingScheduler),
    ));
    let session = session(executor.clone(), CancellationToken::new());
    let error = session.compile_module(&module(32, &[])).err().unwrap();
    assert!(error.to_string().contains("host queue closed"));
    assert_eq!(executor.stats().admitted, 0);
}

#[test]
fn backend_panic_becomes_contextual_error_and_releases_permit() {
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(1, 1, 1).unwrap()));
    let machine = executor_machine::InterruptMachine::new(1, CancellationToken::new());
    let context = CompileContext::new(Arc::new(machine), CompileOptions::off())
        .with_executor(executor.clone());
    let session = CompileSession::from_context(Arc::new(context));
    let module = module(1, &[]);
    let source = module.iter_functions().next().unwrap();
    let error = session.compile(source).unwrap_err();
    assert_eq!(error.function(), Some("f0"));
    assert!(error.to_string().contains("injected backend panic"));
    assert_eq!(executor.stats().active, 0);
    assert!(!session.compile(source).unwrap().function.code.is_empty());
    assert_eq!(executor.stats().admitted, 2);
}

#[test]
fn cancellation_during_backend_work_releases_resources_without_output() {
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(2, 2, 1).unwrap()));
    let cancel = CancellationToken::new();
    let machine = executor_machine::InterruptMachine::new(2, cancel.clone());
    let context = CompileContext::new(Arc::new(machine), CompileOptions::off())
        .with_executor(executor.clone())
        .with_cancellation(cancel);
    let session = CompileSession::from_context(Arc::new(context));
    assert!(session.compile_module(&module(256, &[])).is_err());
    assert_eq!(executor.stats().active, 0);
    assert!(executor.stats().admitted > 0, "必须是在任务开始后取消");
    assert!(executor.stats().admitted <= 2);
}

/// 常规回归保留默认负载；跨平台测量入口在独立进程中选择负载和预算。
/// 实验参数不参与生产配置，跨 ISA 只编译并核对产物，不执行客体指令。
#[test]
fn measure_executor_budgets() {
    executor_measurement::run();
}
