//! 客体结果使用独立字节流，进程状态只说明工具是否成功。通用接收端不识别 ISA。
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// 调用夹具要求的返回通道；寄存器映射由具体执行器实现，接收端只保留位模式。
/// 此处的 64 位载荷是测试接口能力，不推断客体的指针宽度或浮点格式全集。
#[derive(Clone, Copy)]
pub(super) enum ResultKind {
    Integer,
    F64,
}

/// 版本 1：八字节头 + 八字节小端返回寄存器位模式。载荷宽度是当前测试
/// 接口的传输能力，不是客体指针、指令或对象容器宽度，也不推断有符号性。
pub(super) const HEADER: [u8; 8] = *b"FGRS\x01\x08\0\0";
/// 硬件异常与正常返回使用不同记录头，载荷保留具体执行器的异常寄存器位模式。
pub(super) const ERROR_HEADER: [u8; 8] = *b"FGER\x01\x08\0\0";
const RECORD_BYTES: usize = HEADER.len() + 8;
const STDERR_LIMIT: u64 = 64 * 1024;
/// 默认超时 15 秒；可用 `FORGE_GUEST_TIMEOUT_SECS` 环境变量覆盖（CI/QEMU 较慢时设成 60）。
pub(super) fn timeout() -> Duration {
    std::env::var("FORGE_GUEST_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(15))
}

fn decode(bytes: &[u8]) -> Result<u64, String> {
    if bytes.len() == RECORD_BYTES && bytes[..ERROR_HEADER.len()] == ERROR_HEADER {
        let code = u64::from_le_bytes(bytes[ERROR_HEADER.len()..].try_into().unwrap());
        return Err(format!("客体异常：{code:#x}"));
    }
    if bytes.len() != RECORD_BYTES || bytes[..HEADER.len()] != HEADER {
        return Err(format!(
            "客体结果记录缺失或损坏：{} 字节，要求版本 1 的 {RECORD_BYTES} 字节记录",
            bytes.len()
        ));
    }
    Ok(u64::from_le_bytes(
        bytes[HEADER.len()..].try_into().unwrap(),
    ))
}

/// 独占目录和新建文件隔离每次运行，不能读到上一次执行遗留的成功记录。
struct Files(PathBuf);

impl Files {
    fn new() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "forge-guest-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("创建客体运行目录：{e}")),
            }
        }
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        for name in ["image.elf", "result.bin", "stderr.log"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        // 只删除本次创建的已知文件及空目录，不递归清理调用者内容。
        let _ = fs::remove_dir(&self.0);
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // try_wait/读取失败或 panic 同样不得遗留进程；终止后回收再删除它的输入文件。
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait(child: &mut Child, files: &Files, timeout: Duration) -> Result<ExitStatus, String> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| format!("等待执行器：{e}"))? {
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            return Err(format!("执行器超时（{} ms）", timeout.as_millis()));
        }
        for (name, limit) in [
            ("result.bin", RECORD_BYTES as u64),
            ("stderr.log", STDERR_LIMIT),
        ] {
            let size = fs::metadata(files.0.join(name))
                .map_err(|e| e.to_string())?
                .len();
            if size > limit {
                return Err(format!("执行器输出 {name} 超过 {limit} 字节"));
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// configure 交付实际进程及 UART 配置，stdout 必须仅包含结果记录；stderr 独立保留。
/// 使用文件重定向防止管道写满阻塞。读取始终有界，超时与错误路径共用进程回收。
pub(super) fn run(
    elf: &[u8],
    configure: impl FnOnce(&Path) -> Command,
    timeout: Duration,
) -> Result<u64, String> {
    let files = Files::new()?;
    let kernel = files.0.join("image.elf");
    fs::write(&kernel, elf).map_err(|e| format!("写入客体镜像：{e}"))?;
    let stdout = File::create_new(files.0.join("result.bin")).map_err(|e| e.to_string())?;
    let stderr = File::create_new(files.0.join("stderr.log")).map_err(|e| e.to_string())?;
    let mut command = configure(&kernel);
    command.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW：测试进程不打开控制台窗口。
    }
    let mut child = Running(command.spawn().map_err(|e| format!("启动执行器：{e}"))?);
    // Command 可能保有重定向文件句柄；在 Files 清理之前显式释放。
    drop(command);
    let status = wait(&mut child.0, &files, timeout);
    drop(child);
    let mut stderr = Vec::new();
    File::open(files.0.join("stderr.log"))
        .and_then(|f| f.take(STDERR_LIMIT + 1).read_to_end(&mut stderr))
        .map_err(|e| format!("读取执行器诊断：{e}"))?;
    let diagnostic = String::from_utf8_lossy(&stderr);
    let status = status.map_err(|e| format!("{e}\n{diagnostic}"))?;
    if !status.success() {
        return Err(format!("执行器失败：{status}\n{diagnostic}"));
    }
    if stderr.len() as u64 > STDERR_LIMIT {
        return Err("执行器诊断超过长度限制".into());
    }
    let mut bytes = Vec::new();
    File::open(files.0.join("result.bin"))
        .and_then(|f| f.take(RECORD_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("读取客体结果：{e}"))?;
    decode(&bytes).map_err(|e| format!("{e}\n{diagnostic}"))
}

#[cfg(test)]
#[path = "guest_result_tests.rs"]
mod tests;
