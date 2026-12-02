//! 外部同步作业的异常与排队取消必须归还共享额度。
use forge_codegen::{CancellationToken, CompileExecutor, CompileResources, ExecutionLimits};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn resources() -> CompileResources {
    CompileResources::new(
        Arc::new(CompileExecutor::new(ExecutionLimits::new(1, 1, 1).unwrap())),
        CancellationToken::new(),
    )
}

#[test]
fn unwind_and_reentrance_release_budget_for_later_work() {
    let resources = resources();
    let error = resources
        .run::<()>(|| panic!("external work failed"))
        .unwrap_err();
    assert!(error.to_string().contains("external work failed"));
    assert_eq!(resources.executor().stats().active, 0);
    let error = resources.run(|| resources.run(|| Ok(()))).unwrap_err();
    assert!(error.to_string().contains("重入"), "{error}");
    assert_eq!(resources.executor().stats().active, 0);
    assert_eq!(resources.run(|| Ok(42)).unwrap(), 42);
    assert_eq!(resources.executor().stats().admitted, 3);
}

#[test]
fn cancelled_waiter_finishes_without_waiting_for_active_work() {
    let active = resources();
    let queued = CompileResources::new(active.executor().clone(), CancellationToken::new());
    std::thread::scope(|scope| {
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let owner = active.clone();
        let job = scope.spawn(move || {
            owner.run(|| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
        });
        ready.recv().unwrap();
        let (finished, result) = mpsc::channel();
        let waiter = queued.clone();
        let waiting = scope.spawn(move || {
            finished
                .send(waiter.run(|| panic!("cancelled work must not execute")))
                .unwrap();
        });
        // 保持容量占满，取消只能让排队者退出，不能撤销另一个取消域中的任务。
        assert!(result.recv_timeout(Duration::from_millis(100)).is_err());
        queued.cancellation().cancel();
        let cancelled: Result<(), _> = result.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(cancelled.unwrap_err().to_string().contains("取消"));
        assert_eq!(active.executor().stats().admitted, 1);
        assert_eq!(active.executor().stats().active, 1);
        release.send(()).unwrap();
        job.join().unwrap().unwrap();
        waiting.join().unwrap();
    });
    assert_eq!(active.executor().stats().active, 0);
    active.run(|| Ok(())).unwrap();
    assert_eq!(active.executor().stats().admitted, 2);
}
