//! 客体内核的cgroup v2限额。宿主预算估算不代替此处的内存／任务控制器。
//! 目录属于本次启动的测试系统，每份测试在exec前加入自己的组；init留在组外回收。
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn write(fd: c_int, bytes: *const c_void, count: usize) -> isize;
    fn close(fd: c_int) -> c_int;
}

#[derive(Default)]
pub struct Limits {
    memory_bytes: Option<u64>,
    tasks: Option<u64>,
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

fn number(path: &Path) -> io::Result<u64> {
    std::fs::read_to_string(path)?
        .trim()
        .parse()
        .map_err(|_| invalid("内核资源计数不是u64整数"))
}

fn field(path: &Path, name: &str) -> io::Result<u64> {
    let text = std::fs::read_to_string(path)?;
    let mut values = text.lines().filter_map(|line| {
        let (key, value) = line.split_once(' ')?;
        (key == name).then_some(value)
    });
    let value = values
        .next()
        .ok_or_else(|| invalid("内核资源计数缺少字段"))?;
    if values.next().is_some() {
        return Err(invalid("内核资源计数字段重复"));
    }
    value.parse().map_err(|_| invalid("内核资源计数字段无效"))
}

impl Limits {
    pub fn read() -> io::Result<Self> {
        let text = std::fs::read_to_string("/test-resource-limits.tsv")?;
        let mut limits = Self::default();
        for line in text.lines() {
            let (name, value) = line
                .split_once('\t')
                .ok_or_else(|| invalid("资源限额记录缺少分隔符"))?;
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid("资源限额必须为十进制正整数"));
            }
            let value = value
                .parse::<u64>()
                .map_err(|_| invalid("资源限额超出u64"))?;
            if value == 0 || value == u64::MAX {
                return Err(invalid("资源限额必须非零且有限"));
            }
            let slot = match name {
                "memory_bytes" => &mut limits.memory_bytes,
                "tasks" => &mut limits.tasks,
                _ => return Err(invalid("未知资源限额")),
            };
            if slot.replace(value).is_some() {
                return Err(invalid("资源限额重复"));
            }
        }
        if limits.memory_bytes.is_some() || limits.tasks.is_some() {
            // 这是客体sysfs的Linux UAPI入口，非宿主机器的安装目录。
            super::mounted("cgroup2", "/sys/fs/cgroup")?;
            let available = std::fs::read_to_string("/sys/fs/cgroup/cgroup.controllers")?;
            let mut selected = Vec::new();
            for (required, name) in [
                (limits.memory_bytes.is_some(), "memory"),
                (limits.tasks.is_some(), "pids"),
            ] {
                if required {
                    if !available
                        .split_whitespace()
                        .any(|controller| controller == name)
                    {
                        return Err(invalid("客体内核缺少所需cgroup控制器"));
                    }
                    selected.push(format!("+{name}"));
                }
            }
            std::fs::write("/sys/fs/cgroup/cgroup.subtree_control", selected.join(" "))?;
        }
        Ok(limits)
    }

    pub fn group(&self, index: usize, name: &str) -> io::Result<Option<Group>> {
        if self.memory_bytes.is_none() && self.tasks.is_none() {
            return Ok(None);
        }
        let path = PathBuf::from(format!("/sys/fs/cgroup/forge-test-{index}"));
        std::fs::create_dir(&path)?;
        let mut actual_memory = None;
        if let Some(bytes) = self.memory_bytes {
            std::fs::write(path.join("memory.max"), bytes.to_string())?;
            std::fs::write(path.join("memory.oom.group"), "1")?;
            // 支持swap控制器时禁止交换，避免靠换出突破工作内存的边界。
            if path.join("memory.swap.max").exists() {
                std::fs::write(path.join("memory.swap.max"), "0")?;
            }
            let actual = number(&path.join("memory.max"))?;
            if actual == 0 || actual > bytes {
                return Err(invalid("内核实际内存限额未满足请求"));
            }
            actual_memory = Some(actual);
        }
        if let Some(tasks) = self.tasks {
            std::fs::write(path.join("pids.max"), tasks.to_string())?;
            if number(&path.join("pids.max"))? != tasks {
                return Err(invalid("内核实际任务限额未满足请求"));
            }
        }
        println!(
            "FORGE_LINUX_TEST_LIMIT={name} MEMORY={} TASKS={}",
            actual_memory.map_or_else(|| "max".to_owned(), |value| value.to_string()),
            self.tasks
                .map_or_else(|| "max".to_owned(), |value| value.to_string())
        );
        Ok(Some(Group {
            path,
            memory: actual_memory.is_some(),
            tasks: self.tasks.is_some(),
        }))
    }
}

pub struct Group {
    path: PathBuf,
    memory: bool,
    tasks: bool,
}

impl Group {
    pub fn membership(&self) -> io::Result<CString> {
        CString::new(
            self.path
                .join("cgroup.procs")
                .as_os_str()
                .as_encoded_bytes(),
        )
        .map_err(|_| invalid("cgroup路径包含NUL"))
    }

    pub fn finish(self, name: &str) -> io::Result<()> {
        let leftover = field(&self.path.join("cgroup.events"), "populated")?;
        if leftover != 0 {
            // 回收整个自有组，不能遗留测试启动的孙进程；init本身始终不在组内。
            std::fs::write(self.path.join("cgroup.kill"), "1")?;
            let deadline = Instant::now() + Duration::from_secs(5);
            while field(&self.path.join("cgroup.events"), "populated")? != 0 {
                if Instant::now() >= deadline {
                    return Err(invalid("测试资源组未完整回收"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let peak = if self.memory {
            number(&self.path.join("memory.peak"))?
        } else {
            0
        };
        let oom = if self.memory {
            field(&self.path.join("memory.events"), "oom_kill")?
        } else {
            0
        };
        let denied = if self.tasks {
            field(&self.path.join("pids.events"), "max")?
        } else {
            0
        };
        println!(
            "FORGE_LINUX_TEST_RESOURCE={name} MEMORY_PEAK={peak} OOM_KILLS={oom} TASK_DENIALS={denied} LEFTOVER={leftover}"
        );
        std::fs::remove_dir(self.path)?;
        Ok(())
    }
}

/// fork后只调用POSIX允许的open/write/close；CString在fork前创建，闭包不分配、不锁。
/// 写入0由内核解释为当前进程，确保exec及动态库初始化之前已经受限。
pub fn join(path: &CStr) -> io::Result<()> {
    let fd = unsafe { open(path.as_ptr(), 1) }; // Linux O_WRONLY；不打开普通宿主文件。
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let count = unsafe { write(fd, b"0".as_ptr().cast(), 1) };
    let result = if count < 0 {
        Err(io::Error::last_os_error())
    } else if count != 1 {
        Err(io::Error::from_raw_os_error(5))
    } else {
        Ok(())
    };
    let closed = unsafe { close(fd) };
    if closed != 0 && result.is_ok() {
        return Err(io::Error::last_os_error());
    }
    result
}
