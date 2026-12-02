//! 真实动态库的共享额度、操作系统线程观察及取消后结果槽回收。
use super::library;
use forge_codegen::ir::{FuncRef, FunctionBuilder, FunctionSignature, Module, TypeId};
use forge_codegen::{
    CancellationToken, CompileExecutor, CompileInput, CompileOptions, CompileResources,
    DiagnosticOptions, ExecutionLimits, FunctionRequest, Parallelism,
};
use forge_isa_runtime::mem::ExecutableMemory;
use forge_plugin::PluginLoader;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::time::{Duration, Instant};

#[path = "plugin_resource_control.rs"]
mod control;

struct ReleaseGate(control::ControlFn);
impl Drop for ReleaseGate {
    fn drop(&mut self) {
        unsafe { (self.0)(control::RELEASE) };
    }
}

struct StopMonitor<'a>(&'a AtomicBool);
impl Drop for StopMonitor<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn resources(executor: &Arc<CompileExecutor>) -> CompileResources {
    CompileResources::new(executor.clone(), CancellationToken::new())
}

fn module(prefix: &str, functions: usize) -> Module {
    let mut module = Module::new();
    for index in 0..functions {
        let mut builder = FunctionBuilder::new(
            format!("{prefix}_{index}"),
            module.types.clone(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        builder.create_entry_block();
        let value = builder.constant(i64::try_from(index).unwrap());
        builder.ret(&[value]);
        module.add_function(builder.finish().unwrap());
    }
    module
}

fn status(name: &str) -> usize {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn large_module_requests_share_host_budget_without_nested_worker_threads() {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
    let backend = registry.lookup("demoplugin").unwrap();
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let modules = [module("first", 1024), module("second", 1024)];
    let options = CompileOptions::off().with_parallel(Parallelism::Threads(usize::MAX));
    for capacity in [1, 2] {
        let executor = Arc::new(CompileExecutor::new(
            ExecutionLimits::new(capacity, capacity, 1).unwrap(),
        ));
        let baseline = status("Threads:");
        let peak = AtomicUsize::new(baseline);
        let samples = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let start = Barrier::new(4);
        let elapsed = Instant::now();
        std::thread::scope(|scope| {
            // 调用线程失败展开时也停止观察者，不能让测试退出卡在scope回收。
            let _stop = StopMonitor(&stop);
            let monitor = scope.spawn(|| {
                while !stop.load(Ordering::Acquire) {
                    peak.fetch_max(status("Threads:"), Ordering::Relaxed);
                    samples.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let mut callers = Vec::new();
            for worker in 0..4 {
                let executor = &executor;
                let modules = &modules;
                let backend = &backend;
                let abi = &abi;
                let options = &options;
                let start = &start;
                callers.push(scope.spawn(move || {
                    start.wait();
                    let resource = resources(executor);
                    for round in 0..4 {
                        let index = worker * 100 + round;
                        let artifact = backend
                            .compile(&FunctionRequest {
                                input: CompileInput::Module {
                                    module: &modules[worker % 2],
                                    entry: FuncRef::from_raw(index as u32),
                                },
                                options,
                                abi,
                                resources: &resource,
                            })
                            .unwrap();
                        artifact.validate().unwrap();
                        assert!(artifact.function.relocations.is_empty());
                        let memory = ExecutableMemory::new(&artifact.function.code).unwrap();
                        // 目标与当前客体均为x86_64；无导入整数函数的映射与远端结果覆盖整个调用。
                        let entry: unsafe extern "C" fn() -> i64 =
                            unsafe { memory.get_fn(0).unwrap() };
                        assert_eq!(unsafe { entry() }, index as i64);
                    }
                }));
            }
            for caller in callers {
                caller.join().unwrap();
            }
            stop.store(true, Ordering::Release);
            monitor.join().unwrap();
        });
        let stats = executor.stats();
        assert_eq!(stats.active, 0);
        assert_eq!(stats.admitted, 16);
        assert_eq!(stats.peak_active, capacity);
        assert!(samples.load(Ordering::Relaxed) > 0);
        // 允许四个已知调用线程和一个采样线程，插件串行入口不能再创建worker池。
        assert!(peak.load(Ordering::Relaxed) <= baseline + 5);
        assert_eq!(status("Threads:"), baseline);
        println!(
            "PLUGIN_RESOURCE_OBSERVATION capacity={capacity} requests=16 module_functions=1024 elapsed_ms={} sampled_peak_threads={} baseline_threads={baseline} samples={} peak_active={} vm_hwm_kib={}",
            elapsed.elapsed().as_millis(),
            peak.load(Ordering::Relaxed),
            samples.load(Ordering::Relaxed),
            stats.peak_active,
            status("VmHWM:")
        );
    }
}

#[test]
fn native_cancellation_returns_budget_and_every_remote_result_slot() {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
    let backend = registry.lookup("demoplugin").unwrap();
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(1, 1, 1).unwrap()));
    let active = resources(&executor);
    let queued = resources(&executor);
    let raw = unsafe { libloading::Library::new(library()) }.unwrap();
    let control =
        *unsafe { raw.get::<control::ControlFn>(b"__forge_fixture_resource_control") }.unwrap();
    assert_eq!(unsafe { control(u32::MAX) }, control::ERROR);
    let mut builder = FunctionBuilder::new(
        "native_cancellation_work",
        forge_codegen::ir::TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    builder.create_entry_block();
    let value = builder.constant(42i64);
    builder.ret(&[value]);
    let function = builder.finish().unwrap();
    let options = CompileOptions::off();
    let queued_path =
        std::env::temp_dir().join(format!("plugin-queued-{}.jsonl", std::process::id()));
    assert!(!queued_path.exists());
    let queued_options = CompileOptions::off().with_diagnostics(
        DiagnosticOptions::new().with_event_path(Some(queued_path.to_str().unwrap().into())),
    );
    std::thread::scope(|scope| {
        assert_eq!(unsafe { control(control::ARM) }, control::OK);
        // 断言失败展开时先放开原生调用，再由scope回收线程，避免永久等待。
        let _release = ReleaseGate(control);
        let (finished, outcome) = mpsc::channel();
        let backend = &backend;
        let function = &function;
        let active = &active;
        let abi = &abi;
        scope.spawn(move || {
            let result = backend.compile(&FunctionRequest {
                input: CompileInput::Function {
                    function,
                    target: None,
                },
                options: &options,
                abi,
                resources: active,
            });
            let _ = finished.send(result);
        });
        assert_eq!(
            unsafe { control(control::WAIT_ENTERED) },
            control::OK,
            "未观察到真实插件进入指令选择"
        );
        assert_eq!(executor.stats().active, 1);
        assert!(outcome.try_recv().is_err(), "必须在原生调用尚未结束时取消");
        let queued = &queued;
        let (ready, waiting) = mpsc::channel();
        let (done, cancelled) = mpsc::channel();
        scope.spawn(move || {
            ready.send(()).unwrap();
            let result = backend.compile(&FunctionRequest {
                input: CompileInput::Function {
                    function,
                    target: None,
                },
                options: &queued_options,
                abi,
                resources: queued,
            });
            let _ = done.send(result);
        });
        waiting.recv().unwrap();
        assert!(
            cancelled.recv_timeout(Duration::from_millis(50)).is_err(),
            "额度占满时，后续请求必须等待准入"
        );
        queued.cancellation().cancel();
        let error = cancelled
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("取消"));
        assert!(!queued_path.exists(), "排队取消不能进入插件或创建诊断结果");
        assert_eq!(executor.stats().admitted, 1);
        assert_eq!(executor.stats().active, 1);
        active.cancellation().cancel();
        assert_eq!(executor.stats().active, 1, "原生调用未返回前仍须占用额度");
        assert!(outcome.try_recv().is_err(), "取消不能强制抢占原生调用");
        assert_eq!(unsafe { control(control::RELEASE) }, control::OK);
        let error = outcome
            .recv_timeout(Duration::from_secs(30))
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("取消"));
    });
    assert_eq!(executor.stats().active, 0);
    // 从同一动态库实际领取全部结果槽，证明取消结果已释放；超额请求必须拒绝。
    let request =
        *unsafe { raw.get::<forge_codegen::plugin_abi::RequestFn>(b"__forge_plugin_request") }
            .unwrap();
    let release =
        *unsafe { raw.get::<forge_codegen::plugin_abi::ReleaseFn>(b"__forge_plugin_release") }
            .unwrap();
    let owner = forge_codegen::plugin_abi::RequestCancellation::new(&CancellationToken::new());
    let signal = owner.as_raw();
    let mut handles = Vec::new();
    for _ in 0..forge_codegen::plugin_abi::MAX_LIVE_RESULTS {
        let handle =
            unsafe { request(forge_codegen::plugin_abi::OP_METADATA, std::ptr::null(), 0, &signal) };
        if handle == 0 {
            for handle in handles {
                unsafe { release(handle) };
            }
            panic!("取消后仍有未归还的远端结果槽");
        }
        handles.push(handle);
    }
    let exhausted = unsafe { request(forge_codegen::plugin_abi::OP_METADATA, std::ptr::null(), 0, &signal) };
    for handle in handles {
        assert_eq!(
            unsafe { release(handle) },
            forge_codegen::plugin_abi::TRANSPORT_OK
        );
    }
    assert_eq!(exhausted, 0);
    let recovery = module("recovered", 1);
    let artifact = backend
        .compile(&FunctionRequest {
            input: CompileInput::Module {
                module: &recovery,
                entry: FuncRef::from_raw(0),
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &resources(&executor),
        })
        .unwrap();
    artifact.validate().unwrap();
    assert!(artifact.function.relocations.is_empty());
    let memory = ExecutableMemory::new(&artifact.function.code).unwrap();
    // 恢复请求的独立预期为0，映射与原生结果保持到调用结束。
    let entry: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0).unwrap() };
    assert_eq!(unsafe { entry() }, 0);
    assert_eq!(executor.stats().admitted, 2);
    assert_eq!(executor.stats().active, 0);
    println!(
        "PLUGIN_RESOURCE_RECOVERY queued_cancelled=1 native_cancelled=1 recovered_slots={} admitted=2 active=0",
        forge_codegen::plugin_abi::MAX_LIVE_RESULTS
    );
}
