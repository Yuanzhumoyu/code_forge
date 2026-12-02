//! 编译资源的共享所有者。模块只分发任务，函数管线统一领取准入额度。
//!
//! 因此并发模块与直接 compile 调用共享同一预算；模块等待子任务时不占函数额度。
//! 默认执行器按进程共享，也可由宿主显式构造并注入上下文。这里没有编译选项默认值。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use forge_ir::IrError;

/// 一次请求的协作式取消信号，克隆值指向同一信号，取消后不能复位。
///
/// 等待准入的任务和阶段边界会检查它；正在执行的单个 pass 不会被强行终止。
/// 为下一次请求构造新 token，避免旧请求的晚到取消影响新请求。
#[derive(Clone, Default)]
pub struct CancellationToken(Arc<CancellationState>);

#[derive(Default)]
struct CancellationState {
    cancelled: AtomicBool,
    // 外部信号由拥有者保活；不借用调用栈，也不把 Rust 的 Arc 布局交给插件。
    source: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl CancellationToken {
    /// 新的独立请求，初始未取消。
    pub fn new() -> Self {
        Self::default()
    }

    /// 通知所有共享此信号的任务在下一个检查点结束。
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }

    /// 此请求是否已收到取消。
    pub fn is_cancelled(&self) -> bool {
        if self.0.cancelled.load(Ordering::Acquire) {
            return true;
        }
        if self.0.source.as_ref().is_some_and(|source| source()) {
            // 取消是单向状态。上游已取消后不再轮询，也不能被上游复位重新授予执行。
            self.cancel();
            return true;
        }
        false
    }

    pub(crate) fn from_source(source: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(CancellationState {
            cancelled: AtomicBool::new(false),
            source: Some(Box::new(source)),
        }))
    }

    pub(crate) fn check(&self) -> Result<(), IrError> {
        if self.is_cancelled() {
            Err(IrError::Semantic("编译请求已取消".into()))
        } else {
            Ok(())
        }
    }
}

/// 一次请求使用的资源域；同一请求派生出的函数共享预算和取消信号。
/// 它不包含目标数据，也不序列化进插件协议：进程内同步对象只能由宿主持有。
#[derive(Clone)]
pub struct CompileResources {
    executor: Arc<CompileExecutor>,
    cancellation: CancellationToken,
}

impl CompileResources {
    pub fn new(executor: Arc<CompileExecutor>, cancellation: CancellationToken) -> Self {
        Self {
            executor,
            cancellation,
        }
    }

    pub fn executor(&self) -> &Arc<CompileExecutor> {
        &self.executor
    }

    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub fn with_executor(mut self, executor: Arc<CompileExecutor>) -> Self {
        self.executor = executor;
        self
    }

    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.cancellation = cancellation;
        self
    }

    /// 外部编译器的一次同步作业：准入覆盖编码、执行及结果回收，错误和展开
    /// 都归还额度。取消后不交付产物，但不会强制中断正在执行的原生插件。
    ///
    /// 作业不能同步重入同一执行器。静态 CompileSession 自己在函数入口准入，
    /// 只需传递本对象，不能再包一层 run，否则父子会重复领取同一个预算。
    pub fn run<T>(&self, task: impl FnOnce() -> Result<T, IrError>) -> Result<T, IrError> {
        let _permit = self.executor.acquire(&self.cancellation)?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
            .unwrap_or_else(|payload| Err(panic_error(payload)));
        // 先完成结果回收，再检查晚到取消；取消优先于产物或远端错误的交付。
        self.cancellation.check()?;
        result
    }
}

impl Default for CompileResources {
    fn default() -> Self {
        Self::new(CompileExecutor::shared(), CancellationToken::new())
    }
}

/// 并发与工作内存的准入预算。
///
/// 每个活动函数保留 task_memory_bytes 额度，并发度为 workers 与可容纳任务数的最小值。
/// 额度是宿主选择的工作集估算，不是 allocator/RSS 硬限制；输入、输出、线程栈及
/// 后端自身的分配不受它计量。大函数应使用更大的估算或独立的受限执行器。
#[derive(Clone, Copy, Debug)]
pub struct ExecutionLimits {
    capacity: usize,
    memory_bytes: usize,
    task_memory_bytes: usize,
}

impl ExecutionLimits {
    /// 参数必须非零，且预算至少容纳一个函数；不接受溢出后回绕的配置。
    pub fn new(
        workers: usize,
        memory_bytes: usize,
        task_memory_bytes: usize,
    ) -> Result<Self, String> {
        if workers == 0 || task_memory_bytes == 0 || memory_bytes < task_memory_bytes {
            return Err("执行器需要非零 worker 和可容纳至少一个任务的内存预算".into());
        }
        Ok(Self {
            capacity: workers.min(memory_bytes / task_memory_bytes),
            memory_bytes,
            task_memory_bytes,
        })
    }

    /// 最多同时执行的函数数，也是内置线程池的线程数。
    pub fn capacity(self) -> usize {
        self.capacity
    }

    pub fn memory_bytes(self) -> usize {
        self.memory_bytes
    }

    pub fn task_memory_bytes(self) -> usize {
        self.task_memory_bytes
    }
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        // 默认预算最多准入 8 个函数；可用 CPU 较少时进一步收缩。
        // 这是工作集预留策略，不能当作任意 IR 的实际峰值保证。
        Self::new(
            std::thread::available_parallelism().map_or(1, usize::from),
            256 * 1024 * 1024,
            32 * 1024 * 1024,
        )
        .expect("默认执行器预算有效")
    }
}

/// 宿主调度器接入点，可在拥有查询 TLS 等线程上下文的已有池中执行 lane。
///
/// 必须让每个 0..lanes 执行一次，并在全部回调结束后返回。回调只借用当前请求，
/// 不能保存到调用之后；错误返回也必须先等待已启动回调结束。调度器只负责线程安排，
/// 函数预算仍由 CompileExecutor 统一约束。回调中不得等待同执行器的嵌套编译请求。
/// lanes 只承载有限数量的执行循环，不表示创建同等数量的 OS 线程。
pub trait CompileScheduler: Send + Sync {
    fn run(&self, lanes: usize, task: &(dyn Fn(usize) + Sync)) -> Result<(), String>;
}

struct BuiltinScheduler {
    #[cfg(feature = "parallel")]
    capacity: usize,
    #[cfg(feature = "parallel")]
    pool: OnceLock<Result<rayon::ThreadPool, String>>,
}

impl CompileScheduler for BuiltinScheduler {
    fn run(&self, lanes: usize, task: &(dyn Fn(usize) + Sync)) -> Result<(), String> {
        #[cfg(feature = "parallel")]
        if lanes > 1 {
            use rayon::prelude::*;
            // 自有固定池，不使用 Rayon 的全局配置；只在首次并行请求时创建。
            // Windows lowering/regalloc 的深调用需要与仓库主线程相同的 8 MiB 栈。
            let pool = self.pool.get_or_init(|| {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(self.capacity)
                    .stack_size(8 * 1024 * 1024)
                    .thread_name(|i| format!("forge-compile-{i}"))
                    .build()
                    .map_err(|e| format!("无法创建编译线程池：{e}"))
            });
            return match pool {
                Ok(pool) => {
                    pool.install(|| (0..lanes).into_par_iter().for_each(task));
                    Ok(())
                }
                Err(error) => Err(error.clone()),
            };
        }
        // 无 parallel 特性时不隐式创建 OS 线程。Threads(n) 表示上限，允许串行。
        for lane in 0..lanes {
            task(lane);
        }
        Ok(())
    }
}

/// 执行器的当前准入数和峰值，可供宿主观测与资源回归使用。
#[derive(Clone, Copy, Debug, Default)]
pub struct ExecutionStats {
    pub active: usize,
    pub peak_active: usize,
    pub admitted: usize,
}

/// 多模块和单函数共用的资源预算与调度器；通过 Arc 注入 CompileContext。
///
/// 额度覆盖函数优化到发射完成。模块输入/结果表由调用者持有；本类型不限制
/// 同时提交但尚未运行的模块数，宿主还应限制自身请求队列的长度和输入大小。
pub struct CompileExecutor {
    limits: ExecutionLimits,
    scheduler: Arc<dyn CompileScheduler>,
    state: Mutex<ExecutionStats>,
    available: Condvar,
}

thread_local! {
    // 只跟踪线程已经领取的资源，绝不承载编译配置。拒绝同步重入，避免自己等自己。
    static ACTIVE_EXECUTORS: RefCell<BTreeSet<usize>> = const { RefCell::new(BTreeSet::new()) };
}

impl CompileExecutor {
    /// 构造独立预算域。线程池按需创建，跨模块复用到最后一个所有者释放。
    pub fn new(limits: ExecutionLimits) -> Self {
        Self::with_scheduler(
            limits,
            Arc::new(BuiltinScheduler {
                #[cfg(feature = "parallel")]
                capacity: limits.capacity,
                #[cfg(feature = "parallel")]
                pool: OnceLock::new(),
            }),
        )
    }

    /// 接入已有宿主调度器，执行器本身不再创建线程池。
    pub fn with_scheduler(limits: ExecutionLimits, scheduler: Arc<dyn CompileScheduler>) -> Self {
        Self {
            limits,
            scheduler,
            state: Mutex::new(ExecutionStats::default()),
            available: Condvar::new(),
        }
    }

    /// 默认上下文共用此资源所有者；独立创建的执行器属于宿主的独立预算域。
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<CompileExecutor>> = OnceLock::new();
        Arc::clone(SHARED.get_or_init(|| Arc::new(Self::new(ExecutionLimits::default()))))
    }

    pub fn limits(&self) -> ExecutionLimits {
        self.limits
    }

    pub fn stats(&self) -> ExecutionStats {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn dispatch(
        &self,
        lanes: usize,
        task: &(dyn Fn(usize) + Sync),
    ) -> Result<(), IrError> {
        self.check_reentrant()?;
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.scheduler.run(lanes, task)
        })) {
            Ok(result) => result.map_err(IrError::Internal),
            Err(payload) => Err(panic_error(payload)),
        }
    }

    fn check_reentrant(&self) -> Result<(), IrError> {
        let id = self as *const Self as usize;
        if ACTIVE_EXECUTORS.with(|active| active.borrow().contains(&id)) {
            Err(IrError::Internal("编译回调不能同步重入同一个执行器".into()))
        } else {
            Ok(())
        }
    }

    pub(crate) fn acquire(&self, cancel: &CancellationToken) -> Result<Permit<'_>, IrError> {
        self.check_reentrant()?;
        loop {
            // 外部取消源属于宿主代码，可以读取同一执行器的统计。查询必须在状态锁外，
            // 准入检查、计数更新与条件变量等待仍共用状态锁，避免错过额度释放。
            cancel.check()?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.active < self.limits.capacity {
                state.active += 1;
                state.peak_active = state.peak_active.max(state.active);
                state.admitted = state.admitted.saturating_add(1);
                ACTIVE_EXECUTORS
                    .with(|active| active.borrow_mut().insert(self as *const Self as usize));
                return Ok(Permit {
                    executor: self,
                    _thread: PhantomData,
                });
            }
            // 取消 token 可被独立持有，不能依赖下一次任务释放才醒来。超时仅检查信号，
            // 不抢占正在执行的 pass；额度释放仍通过 notify_one 立即通知等待者。
            let state = self
                .available
                .wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
            // wait_timeout 返回时重新持有锁；先归还它，再进入下一次外部取消查询。
            drop(state);
        }
    }
}

pub(crate) struct Permit<'a> {
    executor: &'a CompileExecutor,
    // 领取与释放必须在同一线程，匹配上面的重入跟踪。
    _thread: PhantomData<Rc<()>>,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        ACTIVE_EXECUTORS.with(|active| {
            active
                .borrow_mut()
                .remove(&(self.executor as *const CompileExecutor as usize))
        });
        let mut state = self
            .executor
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        self.executor.available.notify_one();
    }
}

pub(crate) fn panic_error(payload: Box<dyn std::any::Any + Send>) -> IrError {
    let message = match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&str>() {
            Ok(message) => (*message).to_owned(),
            Err(payload) => {
                // 未知 payload 的 Drop 也可能 panic；只遗忘未知类型，普通字符串正常释放。
                // panic=abort 和 OOM 无法由此恢复。
                std::mem::forget(payload);
                "未知 panic payload".into()
            }
        },
    };
    IrError::Internal(format!("编译任务 panic：{message}"))
}

#[cfg(test)]
mod tests;
