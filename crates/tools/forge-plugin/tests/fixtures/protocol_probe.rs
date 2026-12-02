//! 不依赖 forge 的协议参照实现。宿主测试通过它检查初始化失败、编译次数
//! 和结果释放；字节字段手工构造，不复用被测编码器。
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

static MODE: AtomicU32 = AtomicU32::new(0);
static COMPILES: AtomicU32 = AtomicU32::new(0);
static RELEASES: AtomicU32 = AtomicU32::new(0);
static NEXT: AtomicU32 = AtomicU32::new(1);
static INITIALIZE_HOOK: Mutex<Option<unsafe extern "C" fn()>> = Mutex::new(None);
static RUNTIME_VALUE: u32 = 73;
// 独立声明 C 布局，不引用 forge 的 Rust 类型；信号在查询期间由 C 所有权回调保活。
#[repr(C)]
pub struct ProbeCancellation {
    context: *const std::ffi::c_void,
    retain: Option<unsafe extern "C" fn(*const std::ffi::c_void)>,
    release: Option<unsafe extern "C" fn(*const std::ffi::c_void)>,
    poll: Option<unsafe extern "C" fn(*const std::ffi::c_void) -> u8>,
}

type Reply = (u32, Vec<u8>, u32);
fn replies() -> &'static Mutex<BTreeMap<u64, Reply>> {
    static REPLIES: OnceLock<Mutex<BTreeMap<u64, Reply>>> = OnceLock::new();
    REPLIES.get_or_init(|| Mutex::new(BTreeMap::new()))
}
fn u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn text(out: &mut Vec<u8>, value: &str) {
    u32(out, value.len() as u32);
    out.extend_from_slice(value.as_bytes());
}
fn metadata() -> Vec<u8> {
    let mut out = b"FGMETA21".to_vec();
    u32(&mut out, 36);
    u32(&mut out, 20);
    text(&mut out, "protocol_probe");
    text(&mut out, "probe_isa");
    u32(&mut out, 1);
    text(&mut out, "protocol-probe");
    text(&mut out, "name = \"protocol_probe_cc\"\nparent = \"c\"\n");
    text(
        &mut out,
        "isa = \"probe_isa\"\nconv = \"protocol_probe_cc\"\n[pools]\n",
    );
    out
}
fn compiled() -> Vec<u8> {
    let mut out = b"FGCODE21".to_vec();
    u32(&mut out, 36);
    u32(
        &mut out,
        if MODE.load(Ordering::SeqCst) == 4 {
            0
        } else {
            13
        },
    ); // explicit, possibly non-power-of-two entry alignment
    u32(&mut out, 1);
    out.push(COMPILES.load(Ordering::SeqCst) as u8);
    u32(&mut out, 0); // relocations
    u32(&mut out, 1);
    u32(&mut out, 0); // one source row at code offset 0
    u32(&mut out, 1);
    text(&mut out, "probe/source.rs"); // optional file
    u32(&mut out, 1);
    u32(&mut out, 300); // optional line
    u32(&mut out, 0); // absent column, distinct from Some(0)
    u32(&mut out, 1);
    u32(&mut out, 70001); // optional function-owned source scope
    // 按公开协议手写 CFI，覆盖大列号、负坐标、部分保存与状态操作。
    u32(&mut out, 1); // CFI present
    for n in [807, 1, 706, 900] {
        u32(&mut out, n);
    }
    out.extend_from_slice(&(-3i64).to_le_bytes());
    u32(&mut out, 0);
    u32(&mut out, 2); // register return, 16 bits
    u32(&mut out, 1);
    u32(&mut out, 1);
    u32(&mut out, 6); // one row at end, six operations
    u32(&mut out, 0);
    u32(&mut out, 807);
    out.extend_from_slice(&19i64.to_le_bytes());
    u32(&mut out, 1);
    u32(&mut out, 1200);
    out.extend_from_slice(&(-7i64).to_le_bytes());
    u32(&mut out, 2);
    u32(&mut out, 4); // saved / full bytes
    u32(&mut out, 3); // remember
    u32(&mut out, 2);
    u32(&mut out, 706); // same value
    u32(&mut out, 5);
    u32(&mut out, 1200); // undefined
    u32(&mut out, 4); // restore state
    u32(&mut out, 0);
    // no stack objects; explicit target, matching this fixture's independent request layout.
    let target_start = out.len();
    text(&mut out, "probe_isa");
    for n in [0, 0, 0, 1, 0, 8, 8] {
        u32(&mut out, n);
    }
    u32(&mut out, 6);
    for (bits, align) in [(1, 1), (8, 1), (16, 2), (32, 4), (64, 8), (128, 16)] {
        u32(&mut out, bits);
        u32(&mut out, align);
    }
    u32(&mut out, 4);
    for (bits, align) in [(16, 2), (32, 4), (64, 8), (128, 16)] {
        u32(&mut out, bits);
        u32(&mut out, align);
    }
    u32(&mut out, 4);
    for (bits, align) in [(64, 8), (128, 16), (256, 32), (512, 64)] {
        u32(&mut out, bits);
        u32(&mut out, align);
    }
    for n in [0, 4, 8, 16, 32, 64, 16, 1, 8] {
        u32(&mut out, n);
    }
    if MODE.load(Ordering::SeqCst) == 3 {
        u32(&mut out, 2);
        text(&mut out, "custom32.atomic");
        text(&mut out, "lse");
    } else {
        u32(&mut out, 0);
    }
    u32(&mut out, 0); // 明确使用 static 重定位模式。
    u32(&mut out, 0); // 明确不提供对象目标。
    let target = out[target_start..].to_vec();
    let mut signature = b"FGSIG001".to_vec();
    u32(&mut signature, 36);
    signature.extend_from_slice(&target);
    // 手写 void 入口计划。计划格式独立 v10，不跟随外层协议号变更。
    let mut plan = b"FGPLAN10".to_vec();
    text(&mut plan, "c");
    plan.extend_from_slice(&[0, 0, 0]); // revision, variadic, position
    u32(&mut plan, 0); // arguments
    plan.push(4); // Void return
    u32(&mut plan, 0); // return parts
    for n in [1, 1, 0, 0, 0, 0, 1] {
        u32(&mut plan, n);
    }
    plan.extend_from_slice(&[0, 1, 0, 0, 0, 0]); // red zone, named slot, policy
    plan.extend_from_slice(&[0; 24]); // optional regions, saved/hidden/clobber sets
    for _ in 0..2 {
        u32(&mut signature, plan.len() as u32);
        signature.extend_from_slice(&plan);
    }
    for _ in 0..6 {
        u32(&mut signature, 0);
    } // contract + source: variadic and empty params/rets
    u32(&mut signature, 1); // ABI projection present
    for _ in 0..3 {
        u32(&mut signature, 0);
    }
    u32(&mut signature, 0); // builtin convention
    text(&mut signature, "c");
    u32(&mut signature, 0); // signature variadic
    let mut artifact = b"FGART021".to_vec();
    u32(&mut artifact, 36);
    for bytes in [out, signature] {
        u32(&mut artifact, bytes.len() as u32);
        artifact.extend_from_slice(&bytes);
    }
    u32(&mut artifact, 0); // explicit empty object relocation table
    artifact
}

// 按公开 v36 字段表独立检查宿主编码，避免两侧复用同一 codec 掩盖字段错位。
// 此探针不解析 IR，只检查其 blob 长度以及本用例指定的全部请求选项。
pub(crate) fn options_match(mut bytes: &[u8]) -> Option<()> {
    fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, tail) = bytes.split_at_checked(n)?;
        *bytes = tail;
        Some(head)
    }
    fn word(bytes: &mut &[u8]) -> Option<u32> {
        Some(u32::from_le_bytes(take(bytes, 4)?.try_into().ok()?))
    }
    if take(&mut bytes, 8)? != b"FGREQ021" {
        return None;
    }
    // 协议、IR、入口、独立函数、O2、合法化 On、pass Warn、两个打印开关、名称数。
    for expected in [36, 20, 0, 0, 3, 1, 1, 1, 1, 2] {
        if word(&mut bytes)? != expected {
            return None;
        }
    }
    for expected in ["const-fold", "licm"] {
        let len = word(&mut bytes)? as usize;
        if take(&mut bytes, len)? != expected.as_bytes() {
            return None;
        }
    }
    // 寄存器 Off、字段 On、槽初始化 On；两个追踪、过滤和事件路径。
    for expected in [0, 1, 1, 2] {
        if word(&mut bytes)? != expected {
            return None;
        }
    }
    for expected in ["live", "timing"] {
        let len = word(&mut bytes)? as usize;
        if take(&mut bytes, len)? != expected.as_bytes() {
            return None;
        }
    }
    for expected in ["probe", "probe.jsonl"] {
        if word(&mut bytes)? != 1 {
            return None;
        }
        let len = word(&mut bytes)? as usize;
        if take(&mut bytes, len)? != expected.as_bytes() {
            return None;
        }
    }
    // 按排序后的正向名称接收；没有指针位宽标签，也不检测插件所在宿主的 CPU。
    if word(&mut bytes)? != 2 {
        return None;
    }
    for expected in ["custom32.atomic", "lse"] {
        let len = word(&mut bytes)? as usize;
        if take(&mut bytes, len)? != expected.as_bytes() {
            return None;
        }
    }
    if word(&mut bytes)? != 0 {
        return None;
    } // 请求使用 static，不允许插件从宿主猜测模式。
    // 此用例明确提供空 ABI 目录；必须传输且不能替换为插件内置目录。
    if word(&mut bytes)? != 0 {
        return None;
    } // no object target
    let abi_len = word(&mut bytes)? as usize;
    if take(&mut bytes, abi_len)? != b"version = 21\nrules = []\nbindings = []\n" {
        return None;
    }
    let ir_len = word(&mut bytes)? as usize;
    (ir_len > 0 && ir_len == bytes.len()).then_some(())
}

// 独立实现结果绑定编码，避免参照库只会产生字节却不履行 v36 的能力契约。
fn encode_field(mut bytes: &[u8]) -> Option<Vec<u8>> {
    fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, tail) = bytes.split_at_checked(n)?;
        *bytes = tail;
        Some(head)
    }
    fn word(bytes: &mut &[u8]) -> Option<u32> {
        Some(u32::from_le_bytes(take(bytes, 4)?.try_into().ok()?))
    }
    fn blob<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
        let len = word(bytes)? as usize;
        take(bytes, len)
    }
    if take(&mut bytes, 8)? != b"FGREL001" || word(&mut bytes)? != 36 {
        return None;
    }
    let handle = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
    if !matches!(replies().lock().unwrap().get(&handle), Some((0, _, 3))) {
        return None;
    }
    let tag = word(&mut bytes)?;
    let width = word(&mut bytes)? as usize;
    let adjustment = word(&mut bytes)? as i32;
    // 本独立目标只编码连续整数，页位段没有对应能力，不能静默当成普通PC差值。
    let relative = matches!(tag, 1 | 0x102);
    if !matches!(tag, 0..=2 | 0x102)
        || (!relative && adjustment != 0)
        || i8::try_from(adjustment).is_err()
    {
        return None;
    }
    let endian = word(&mut bytes)?;
    if endian > 1 {
        return None;
    }
    let value = i128::from_le_bytes(blob(&mut bytes)?.try_into().ok()?);
    if !blob(&mut bytes)?.is_empty() {
        return None;
    }
    let field = blob(&mut bytes)?;
    if width == 0 || width != field.len() || !bytes.is_empty() || (!relative && value < 0) {
        return None;
    }
    if width < 16 {
        let bits = width * 8;
        let valid = if !relative {
            value < (1i128 << bits)
        } else {
            (-(1i128 << (bits - 1))..(1i128 << (bits - 1))).contains(&value)
        };
        if !valid {
            return None;
        }
    }
    let mut output = vec![if value < 0 { 0xff } else { 0 }; width];
    let copied = width.min(16);
    output[..copied].copy_from_slice(&value.to_le_bytes()[..copied]);
    if endian == 1 {
        output.reverse();
    }
    Some(output)
}

fn runtime_address(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.get(..8)? != b"FGRUN001"
        || u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) != 36
    {
        return None;
    }
    let handle = u64::from_le_bytes(bytes.get(12..20)?.try_into().ok()?);
    if !matches!(replies().lock().unwrap().get(&handle), Some((0, _, 3))) {
        return None;
    }
    let len = u32::from_le_bytes(bytes.get(20..24)?.try_into().ok()?) as usize;
    if bytes.len() != 24usize.checked_add(len)? || bytes.get(24..)? != b"probe_runtime" {
        return None;
    }
    let mut output = b"FGADR001".to_vec();
    u32(&mut output, 36);
    output.extend_from_slice(&(std::ptr::addr_of!(RUNTIME_VALUE) as usize as u64).to_le_bytes());
    Some(output)
}

#[unsafe(no_mangle)]
pub extern "C" fn probe_mode(mode: u32) {
    MODE.store(mode, Ordering::SeqCst);
}
#[unsafe(no_mangle)]
pub extern "C" fn probe_compiles() -> u32 {
    COMPILES.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub extern "C" fn probe_releases() -> u32 {
    RELEASES.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub extern "C" fn probe_initialize_hook(hook: Option<unsafe extern "C" fn()>) {
    *INITIALIZE_HOOK.lock().unwrap() = hook;
}
#[unsafe(no_mangle)]
pub extern "C" fn __forge_plugin_abi_version() -> u32 {
    36
}
/// # Safety
/// 非空 input 指向 len 字节只读内存，并在调用期间保持有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __forge_plugin_request(
    op: u32,
    input: *const u8,
    len: usize,
    cancellation: *const ProbeCancellation,
) -> u64 {
    if cancellation.is_null() {
        return 0;
    }
    let signal = unsafe { &*cancellation };
    let (Some(retain), Some(release), Some(poll)) = (signal.retain, signal.release, signal.poll)
    else {
        return 0;
    };
    if signal.context.is_null() {
        return 0;
    }
    unsafe { retain(signal.context) };
    let cancelled = unsafe { poll(signal.context) != 0 };
    unsafe { release(signal.context) };
    if cancelled {
        return 0;
    }
    let (status, bytes) = match op {
        1 if MODE.load(Ordering::SeqCst) == 5 => (0, b"truncated metadata".to_vec()),
        1 => (0, metadata()),
        2 if MODE.load(Ordering::SeqCst) == 1 => (1, b"initialization rejected by probe".to_vec()),
        2 if MODE.load(Ordering::SeqCst) == 6 => (0, vec![1]),
        2 if MODE.load(Ordering::SeqCst) == 7 => {
            (2, b"initialization panic contained by probe".to_vec())
        }
        2 => {
            let hook = *INITIALIZE_HOOK.lock().unwrap();
            if let Some(hook) = hook {
                // 宿主仅安装同进程、生命周期覆盖初始化的可信 C 回调；不持锁跨调用。
                unsafe { hook() };
            }
            (0, Vec::new())
        }
        3 => {
            COMPILES.fetch_add(1, Ordering::SeqCst);
            // 宿主保证 input 在调用期间可读；只有 compile 操作带非空请求。
            if MODE.load(Ordering::SeqCst) == 3
                && (input.is_null()
                    || options_match(unsafe { std::slice::from_raw_parts(input, len) }).is_none())
            {
                (1, b"v36 request options mismatch".to_vec())
            } else {
                (0, compiled())
            }
        }
        5 if !input.is_null() => {
            match runtime_address(unsafe { std::slice::from_raw_parts(input, len) }) {
                Some(bytes) => (0, bytes),
                None => (1, b"invalid runtime request".to_vec()),
            }
        }
        4 if !input.is_null() => {
            // 请求内存由调用者保活；编码只解析字节，不把目标地址当宿主指针。
            match encode_field(unsafe { std::slice::from_raw_parts(input, len) }) {
                Some(bytes) => (0, bytes),
                None => (1, b"invalid field or compilation handle".to_vec()),
            }
        }
        _ => (1, b"unknown operation".to_vec()),
    };
    let handle = NEXT.fetch_add(1, Ordering::SeqCst) as u64;
    replies()
        .lock()
        .unwrap()
        .insert(handle, (status, bytes, op));
    handle
}
/// # Safety
/// len/status 必须有效、对齐且互不重叠；非空 out 须独占 cap 字节且不与输出参数重叠。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __forge_plugin_read(
    handle: u64,
    out: *mut u8,
    cap: usize,
    len: *mut usize,
    status: *mut u32,
) -> u32 {
    let state = replies().lock().unwrap();
    let Some((result_status, bytes, op)) = state.get(&handle) else {
        return 2;
    };
    unsafe {
        len.write(bytes.len());
        status.write(*result_status);
    }
    if cap < bytes.len() {
        return 1;
    }
    if *op == 3 && MODE.load(Ordering::SeqCst) == 2 {
        // 在复制阶段伪造长度变化；宿主必须报错并释放，不能接受被截断产物。
        unsafe {
            len.write(bytes.len() - 1);
        }
    }
    if !bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        }
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn __forge_plugin_release(handle: u64) -> u32 {
    if replies().lock().unwrap().remove(&handle).is_some() {
        RELEASES.fetch_add(1, Ordering::SeqCst);
        0
    } else {
        2
    }
}
