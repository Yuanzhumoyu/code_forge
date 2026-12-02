//! 独立读取内核计数并制造超额请求，验证实际限制与回收，不复用init的限制实现。
unsafe extern "C" {
    fn getpagesize() -> std::ffi::c_int;
}

fn page_size() -> usize {
    usize::try_from(unsafe { getpagesize() })
        .ok()
        .filter(|&size| size > 0)
        .unwrap()
}

#[cfg(not(test))]
fn main() {
    use std::io::{Read, Write};
    let bytes = std::env::args().nth(1).unwrap().parse::<usize>().unwrap();
    println!("FORGE_RESOURCE_HELPER_READY");
    std::io::stdout().flush().unwrap();
    // 父进程先把PID放入另一组，再放行分配；与init的pre_exec路径相互独立。
    std::io::stdin().read_exact(&mut [0]).unwrap();
    let mut allocation = vec![0u8; bytes];
    for index in (0..allocation.len()).step_by(page_size()) {
        // SAFETY: index来自Vec的实际长度；volatile保证每个目标页都被真实写入。
        unsafe { allocation.as_mut_ptr().add(index).write_volatile(1) };
    }
    std::hint::black_box(allocation);
    panic!("超限写入不应全部成功");
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    fn number(path: &Path) -> u64 {
        std::fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    fn counter(path: &Path, key: &str) -> u64 {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .find_map(|line| {
                let mut fields = line.split_whitespace();
                (fields.next()? == key).then(|| fields.next().unwrap().parse().unwrap())
            })
            .unwrap()
    }

    fn group() -> PathBuf {
        let text = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let relative = text
            .lines()
            .find_map(|line| line.strip_prefix("0::/"))
            .unwrap();
        assert!(!relative.is_empty() && !relative.split('/').any(|part| part == ".."));
        Path::new("/sys/fs/cgroup").join(relative)
    }

    fn requested(name: &str) -> u64 {
        std::env::var(name).unwrap().parse().unwrap()
    }

    #[test]
    fn kernel_limits_are_installed_before_tests_start() {
        let group = group();
        let memory = number(&group.join("memory.max"));
        let tasks = number(&group.join("pids.max"));
        assert!(memory > 0 && memory <= requested("FORGE_RESOURCE_MEMORY_BYTES"));
        assert_eq!(tasks, requested("FORGE_RESOURCE_TASKS"));
        assert!(
            std::fs::read_to_string(group.join("cgroup.procs"))
                .unwrap()
                .lines()
                .any(|pid| pid.parse::<u32>().unwrap() == std::process::id())
        );
        println!("RESOURCE-LIMITS-READY memory={memory} tasks={tasks}");
    }

    struct Release(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for Release {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }
    }

    #[test]
    fn kernel_refuses_extra_threads_and_recovers_capacity() {
        let group = group();
        let limit = number(&group.join("pids.max"));
        let baseline = number(&group.join("pids.current"));
        let before = counter(&group.join("pids.events"), "max");
        assert!(baseline > 0 && baseline < limit);
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        std::thread::scope(|scope| {
            let guard = Release(release.clone());
            let mut workers = Vec::new();
            let mut refusal = None;
            for _ in 0..=limit {
                let release = release.clone();
                match std::thread::Builder::new().spawn_scoped(scope, move || {
                    let lock = release.0.lock().unwrap();
                    drop(release.1.wait_while(lock, |released| !*released).unwrap());
                }) {
                    Ok(worker) => workers.push(worker),
                    Err(error) => {
                        refusal = Some(error);
                        break;
                    }
                }
            }
            let peak = number(&group.join("pids.current"));
            drop(guard);
            for worker in workers {
                worker.join().unwrap();
            }
            assert_eq!(refusal.unwrap().kind(), std::io::ErrorKind::WouldBlock);
            assert_eq!(peak, limit);
            assert!(counter(&group.join("pids.events"), "max") > before);
            println!(
                "THREAD-LIMIT-OBSERVATION limit={limit} baseline={baseline} peak={peak} refused=1"
            );
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while number(&group.join("pids.current")) != baseline {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::thread::spawn(|| 42).join().unwrap(), 42);
    }

    struct ProbeGroup(PathBuf);
    impl Drop for ProbeGroup {
        fn drop(&mut self) {
            let _ = std::fs::write(self.0.join("cgroup.kill"), "1");
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn kernel_kills_memory_pressure_child_and_preserves_parent() {
        let own = group();
        let limit = number(&own.join("memory.max")) / 4;
        assert!(limit >= 4 * u64::try_from(super::page_size()).unwrap());
        // 独立的兄弟组保证OOM仅终止压力子进程，父测试继续核对内核原因与退出信号。
        let path = own
            .parent()
            .unwrap()
            .join(format!("forge-memory-probe-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let probe = ProbeGroup(path);
        std::fs::write(probe.0.join("memory.max"), limit.to_string()).unwrap();
        std::fs::write(probe.0.join("memory.oom.group"), "1").unwrap();
        if probe.0.join("memory.swap.max").exists() {
            std::fs::write(probe.0.join("memory.swap.max"), "0").unwrap();
        }
        let actual = number(&probe.0.join("memory.max"));
        let mut child = Command::new(std::env::var("FORGE_RESOURCE_PROBE").unwrap())
            .arg(actual.checked_mul(2).unwrap().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "FORGE_RESOURCE_HELPER_READY");
        std::fs::write(probe.0.join("cgroup.procs"), child.id().to_string()).unwrap();
        child.stdin.take().unwrap().write_all(b"1").unwrap();
        let status = child.wait().unwrap();
        let killed = counter(&probe.0.join("memory.events"), "oom_kill");
        let peak = number(&probe.0.join("memory.peak"));
        assert_eq!(status.signal(), Some(9));
        // OOM事件按内核计数保留；组杀可有多次记账，SIGKILL及计数增加共同证明原因。
        assert!(killed > 0);
        assert!(peak >= actual);
        assert_eq!(counter(&probe.0.join("cgroup.events"), "populated"), 0);
        println!("MEMORY-LIMIT-OBSERVATION limit={actual} peak={peak} oom_kills={killed} signal=9");
        drop(probe);
        assert_eq!(
            vec![73u8; 1024 * 1024]
                .iter()
                .map(|&byte| u64::from(byte))
                .sum::<u64>(),
            73 * 1024 * 1024
        );
    }
}
