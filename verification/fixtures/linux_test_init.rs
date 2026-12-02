//! Linux 测试进程的 init：建立标准文件系统和回环网络，保留每份测试的真实退出状态。
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;

mod linux_test_limits;

#[repr(C)]
struct Identity {
    fields: [[c_char; 65]; 6],
}

#[repr(C)]
struct NetlinkAddress {
    family: u16,
    pad: u16,
    port: u32,
    groups: u32,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    returned: i16,
}

unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        kind: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> c_int;
    fn uname(identity: *mut Identity) -> c_int;
    fn reboot(command: c_int) -> c_int;
    fn if_nametoindex(name: *const c_char) -> c_uint;
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn sendto(
        fd: c_int,
        data: *const c_void,
        bytes: usize,
        flags: c_int,
        address: *const NetlinkAddress,
        address_bytes: c_uint,
    ) -> isize;
    fn recvfrom(
        fd: c_int,
        data: *mut c_void,
        bytes: usize,
        flags: c_int,
        address: *mut NetlinkAddress,
        address_bytes: *mut c_uint,
    ) -> isize;
    fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
}

fn loopback() -> std::io::Result<()> {
    // Linux UAPI：AF_NETLINK=16、SOCK_RAW=3、NETLINK_ROUTE=0。
    // 描述符在启动子进程之前关闭，跨架构不依赖SOCK_CLOEXEC的位值。
    let raw = unsafe { socket(16, 3, 0) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let index = unsafe { if_nametoindex(c"lo".as_ptr()) };
    if index == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let index =
        i32::try_from(index).map_err(|_| std::io::Error::other("回环接口编号超出Linux UAPI"))?;
    // nlmsghdr与ifinfomsg各16字节，整数按客体本机端序写入；IFF_UP只修改对应状态位。
    let mut request = [0u8; 32];
    request[0..4].copy_from_slice(&32u32.to_ne_bytes());
    request[4..6].copy_from_slice(&16u16.to_ne_bytes()); // RTM_NEWLINK
    request[6..8].copy_from_slice(&5u16.to_ne_bytes()); // NLM_F_REQUEST | NLM_F_ACK
    request[8..12].copy_from_slice(&1u32.to_ne_bytes());
    request[20..24].copy_from_slice(&index.to_ne_bytes());
    request[24..28].copy_from_slice(&1u32.to_ne_bytes()); // ifi_flags：IFF_UP
    request[28..32].copy_from_slice(&1u32.to_ne_bytes()); // ifi_change：IFF_UP
    let kernel = NetlinkAddress {
        family: 16,
        pad: 0,
        port: 0,
        groups: 0,
    };
    let address_bytes = c_uint::try_from(std::mem::size_of::<NetlinkAddress>()).unwrap();
    let sent = unsafe {
        sendto(
            fd.as_raw_fd(),
            request.as_ptr().cast(),
            request.len(),
            0,
            &kernel,
            address_bytes,
        )
    };
    if sent < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if usize::try_from(sent).ok() != Some(request.len()) {
        return Err(std::io::Error::other("回环配置请求未完整发送"));
    }
    let mut ready = PollFd {
        fd: fd.as_raw_fd(),
        events: 1,
        returned: 0,
    };
    let observed = unsafe { poll(&mut ready, 1, 5000) };
    if observed < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if observed == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "回环配置未收到内核应答",
        ));
    }
    if ready.returned & 1 == 0 {
        return Err(std::io::Error::other("回环配置套接字失效"));
    }
    let mut reply = [0u8; 256];
    let mut sender = NetlinkAddress {
        family: 0,
        pad: 0,
        port: 0,
        groups: 0,
    };
    let mut sender_bytes = address_bytes;
    let received = unsafe {
        recvfrom(
            fd.as_raw_fd(),
            reply.as_mut_ptr().cast(),
            reply.len(),
            0,
            &mut sender,
            &mut sender_bytes,
        )
    };
    if received < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let received = usize::try_from(received).unwrap();
    // ACK必须来自内核。nlmsgerr含错误整数和原请求头；成功时可省去请求载荷，
    // 不能省去这两个字段，因此连同外层消息头至少需要36字节。
    if received < 36 || sender_bytes != address_bytes || sender.family != 16 || sender.port != 0 {
        return Err(std::io::Error::other("回环配置应答来源或长度无效"));
    }
    let length = u32::from_ne_bytes(reply[0..4].try_into().unwrap());
    let kind = u16::from_ne_bytes(reply[4..6].try_into().unwrap());
    let sequence = u32::from_ne_bytes(reply[8..12].try_into().unwrap());
    if length < 36
        || usize::try_from(length)
            .ok()
            .is_none_or(|length| length > received)
        || kind != 2
        || sequence != 1
    {
        return Err(std::io::Error::other("回环配置应答不匹配本次请求"));
    }
    let error = i32::from_ne_bytes(reply[16..20].try_into().unwrap());
    if error == 0 {
        return Ok(());
    }
    let errno = error
        .checked_neg()
        .filter(|&value| value > 0)
        .ok_or_else(|| std::io::Error::other("回环配置应答的错误号无效"))?;
    Err(std::io::Error::from_raw_os_error(errno))
}

fn mounted(kind: &str, target: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(target)?;
    let kind = CString::new(kind).unwrap();
    let target = CString::new(target).unwrap();
    // 两个 C 字符串及空挂载数据在同步系统调用期间有效。
    if unsafe {
        mount(
            kind.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            0,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn forward(name: &str, stream: &str, mut source: impl Read) -> std::io::Result<u64> {
    // 串口承载内核、stdout和stderr。逐块编码可保留任意字节及独立流，
    // 客体输出中的协议前缀不会变成init记录；偏移和最终长度用于拒绝丢块或重复块。
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buffer = [0u8; 4096];
    let mut offset = 0u64;
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            return Ok(offset);
        }
        let mut data = String::with_capacity(count * 2);
        for byte in &buffer[..count] {
            data.push(char::from(HEX[usize::from(byte >> 4)]));
            data.push(char::from(HEX[usize::from(byte & 15)]));
        }
        // println持有完整stdout锁，两个读取线程的记录不会互相穿插。
        println!("FORGE_LINUX_TEST_OUTPUT={name} STREAM={stream} OFFSET={offset} HEX={data}");
        offset = offset
            .checked_add(u64::try_from(count).unwrap())
            .ok_or_else(|| std::io::Error::other("客体输出长度溢出"))?;
    }
}

fn run() -> std::io::Result<()> {
    for (kind, target) in [
        ("proc", "/proc"),
        ("sysfs", "/sys"),
        ("devtmpfs", "/dev"),
        ("tmpfs", "/tmp"),
    ] {
        mounted(kind, target)?;
    }
    loopback()?;
    let mut identity = Identity {
        fields: [[0; 65]; 6],
    };
    // Linux uname 固定提供六个65字节字段；只在系统调用成功后读取终止字符串。
    if unsafe { uname(&mut identity) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let field = |index: usize| {
        unsafe { CStr::from_ptr(identity.fields[index].as_ptr()) }
            .to_str()
            .unwrap()
    };
    assert_eq!(field(0), "Linux");
    println!("FORGE_LINUX_TEST_KERNEL={} MACHINE={}", field(2), field(4));
    let environment_text = std::fs::read_to_string("/test-environment.tsv")?;
    let mut environment = std::collections::BTreeMap::new();
    for line in environment_text.lines() {
        let (name, value) = line
            .split_once('\t')
            .ok_or_else(|| std::io::Error::other("客体测试环境记录缺少分隔符"))?;
        let mut characters = name.chars();
        let valid_name = characters
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
            && characters.all(|character| character.is_ascii_alphanumeric() || character == '_');
        if !valid_name
            || name == "LD_LIBRARY_PATH"
            || value.contains(&['\0', '\t', '\r'][..])
            || environment.insert(name, value).is_some()
        {
            return Err(std::io::Error::other("客体测试环境记录无效或重复"));
        }
    }
    let limits = linux_test_limits::Limits::read()?;
    for (index, line) in std::fs::read_to_string("/tests.tsv")?.lines().enumerate() {
        let mut fields = line.split('\t');
        let name = fields.next().unwrap();
        let executable = fields.next().unwrap();
        let group = limits.group(index, name)?;
        let mut command = std::process::Command::new(executable);
        command
            // 直接依赖路径以客体根目录为基准；裸库名从已验证的显式运行库目录加载。
            .current_dir("/")
            .env("LD_LIBRARY_PATH", "/lib")
            // 只配置即将启动的子进程，不修改 init 的全局环境或替换系统库搜索目录。
            .envs(&environment)
            .args(fields)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(group) = &group {
            let membership = group.membership()?;
            // SAFETY: 子进程闭包只用预分配的路径和open/write/close，不访问环境、锁或allocator。
            unsafe {
                command.pre_exec(move || linux_test_limits::join(&membership));
            }
        }
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        // 同时排空两个管道，避免stderr写满时阻塞仍在等待stdout的读取者。
        // 读取线程属于init，客体及其子任务仍在原cgroup内接受独立资源限额。
        let (status, stdout_bytes, stderr_bytes) = std::thread::scope(|scope| {
            let output = scope.spawn(|| forward(name, "stdout", stdout));
            let errors = scope.spawn(|| forward(name, "stderr", stderr));
            let status = child.wait()?;
            let output = output
                .join()
                .map_err(|_| std::io::Error::other("stdout转发线程失败"))??;
            let errors = errors
                .join()
                .map_err(|_| std::io::Error::other("stderr转发线程失败"))??;
            Ok::<_, std::io::Error>((status, output, errors))
        })?;
        println!(
            "FORGE_LINUX_TEST_EXIT={name} CODE={} STDOUT_BYTES={stdout_bytes} STDERR_BYTES={stderr_bytes}",
            status.code().unwrap_or(-1),
        );
        if let Some(group) = group {
            group.finish(name)?;
        }
    }
    Ok(())
}

fn main() -> ! {
    if let Err(error) = run() {
        println!("FORGE_LINUX_TEST_INIT_FAILED={error}");
    }
    std::io::stdout().flush().unwrap();
    std::io::stderr().flush().unwrap();
    // libtest 退出和整台系统关闭分别验收，不用关闭成功掩盖失败的测试进程。
    unsafe { reboot(0x4321_fedc) };
    loop {
        std::thread::park();
    }
}
