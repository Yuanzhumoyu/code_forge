use super::*;
use std::sync::mpsc;

fn executor(capacity: usize) -> CompileExecutor {
    CompileExecutor::new(ExecutionLimits::new(capacity, capacity * 1024, 1024).unwrap())
}

#[test]
fn cancellation_source_can_observe_executor_stats_before_admission() {
    let executor = Arc::new(executor(1));
    let observed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancel = CancellationToken::from_source({
        let executor = executor.clone();
        let observed = observed.clone();
        move || {
            // 先用非阻塞探针证明锁边界，旧实现应失败而不是让回归永久死锁。
            let state = executor
                .state
                .try_lock()
                .expect("取消查询不能持有执行器状态锁");
            drop(state);
            assert_eq!(executor.stats().active, 0);
            observed.fetch_add(1, Ordering::SeqCst);
            false
        }
    });
    drop(executor.acquire(&cancel).unwrap());
    assert_eq!(observed.load(Ordering::SeqCst), 1);
    assert_eq!(executor.stats().admitted, 1);
    assert_eq!(executor.stats().active, 0);
}

#[test]
fn cancellation_source_can_observe_executor_stats_after_waiting() {
    let executor = Arc::new(executor(1));
    let held = executor.acquire(&CancellationToken::new()).unwrap();
    let polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancel = CancellationToken::from_source({
        let executor = executor.clone();
        let polls = polls.clone();
        move || {
            let state = executor
                .state
                .try_lock()
                .expect("条件变量唤醒后必须先释放状态锁，再查询外部取消");
            drop(state);
            assert_eq!(executor.stats().active, 1);
            // 首次准许等待；等待唤醒后的第二次查询取消，持有者仍保留额度。
            polls.fetch_add(1, Ordering::SeqCst) >= 1
        }
    });
    std::thread::scope(|scope| {
        let (result_tx, result_rx) = mpsc::channel();
        let executor = &executor;
        let waiter = scope.spawn(move || {
            let result = executor.acquire(&cancel);
            result_tx.send(result.is_err()).unwrap();
        });
        assert!(result_rx.recv_timeout(Duration::from_secs(5)).unwrap());
        waiter.join().unwrap();
    });
    assert_eq!(polls.load(Ordering::SeqCst), 2);
    assert_eq!(executor.stats().admitted, 1);
    drop(held);
    drop(executor.acquire(&CancellationToken::new()).unwrap());
    assert_eq!(executor.stats().active, 0);
    assert_eq!(executor.stats().admitted, 2);
}

#[test]
fn memory_budget_limits_admission_and_waiters_can_cancel() {
    let executor = CompileExecutor::new(ExecutionLimits::new(64, 2048, 1024).unwrap());
    let cancel = CancellationToken::new();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let executor = &executor;
        let holder = scope.spawn(move || {
            let _permit = executor.acquire(&CancellationToken::new()).unwrap();
            ready_tx.send(()).unwrap();
            finish_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let own = executor.acquire(&CancellationToken::new()).unwrap();
        let (waiting_tx, waiting_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let cancel_ref = &cancel;
        scope.spawn(move || {
            waiting_tx.send(()).unwrap();
            let result = executor.acquire(cancel_ref);
            result_tx.send(result.is_err()).unwrap();
        });
        waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        cancel.cancel();
        // 持有者尚未释放。取消必须唤醒等待者，不能等到额度归还。
        assert!(result_rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(executor.stats().active, 2);
        drop(own);
        finish_tx.send(()).unwrap();
        holder.join().unwrap();
    });
    assert_eq!(executor.stats().active, 0);
    assert_eq!(executor.stats().peak_active, 2);
    assert_eq!(executor.stats().admitted, 2);
}

#[test]
fn permit_unwinds_and_reentrant_compilation_is_rejected() {
    let executor = executor(1);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _permit = executor.acquire(&CancellationToken::new()).unwrap();
        assert!(executor.acquire(&CancellationToken::new()).is_err());
        assert!(executor.dispatch(1, &|_| unreachable!()).is_err());
        panic!("simulated compiler failure");
    }));
    assert!(result.is_err());
    assert_eq!(executor.stats().active, 0);
    drop(executor.acquire(&CancellationToken::new()).unwrap());
    assert_eq!(executor.stats().admitted, 2);
}

#[test]
fn invalid_limits_fail_before_creating_threads() {
    assert!(ExecutionLimits::new(0, 1024, 1).is_err());
    assert!(ExecutionLimits::new(2, 1024, 0).is_err());
    assert!(ExecutionLimits::new(2, 1024, 2048).is_err());
    assert_eq!(
        ExecutionLimits::new(usize::MAX, usize::MAX, usize::MAX)
            .unwrap()
            .capacity(),
        1
    );
}

#[test]
fn builtin_scheduler_reuses_bounded_thread_set() {
    let executor = executor(2);
    let threads = Mutex::new(std::collections::HashSet::new());
    for _ in 0..8 {
        #[cfg(feature = "parallel")]
        let overlap = std::sync::Barrier::new(2);
        executor
            .dispatch(2, &|_| {
                let _permit = executor.acquire(&CancellationToken::new()).unwrap();
                threads.lock().unwrap().insert(std::thread::current().id());
                #[cfg(feature = "parallel")]
                overlap.wait();
            })
            .unwrap();
    }
    let threads = threads.into_inner().unwrap();
    if cfg!(feature = "parallel") {
        assert_eq!(threads.len(), 2);
        assert!(!threads.contains(&std::thread::current().id()));
    } else {
        assert_eq!(threads.len(), 1);
        assert!(threads.contains(&std::thread::current().id()));
    }
    assert_eq!(executor.stats().active, 0);
    assert_eq!(executor.stats().admitted, 16);
}
