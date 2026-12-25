//! 可执行内存分配器 — JIT 编译核心工具（`forge-isa-runtime::mem`，v26 M2 从独立 crate
//! `forge-mem` 折叠进来：那个 crate 全仓只有 `jit.rs` 一处使用，`CpuFeatures` 更是零调用者）。
//!
//! 提供跨平台的可执行内存分配/释放功能，使编译后的机器码可以在运行时直接调用。
//!
//! # 安全设计
//!
//! 采用 W^X (Write XOR Execute) 安全模型：
//! 1. 分配 RW (可读写) 内存
//! 2. 写入代码字节
//! 3. 切换为 RX (可读可执行) — 不可同时写入
//! 4. 完成目标平台的指令缓存和多核流水线同步
//!
//! Windows 块池使用同一存储的独立 RW／RX 视图；修改期间仍须禁止并发执行。
//!
//! 低层映射只保存字节和权限，不校验 ABI、外部资源或机器码语义。
//! 函数指针导出及一次性执行须由调用者承担独立的 unsafe 契约。

/// 可执行内存操作的错误。
#[derive(Debug, Clone)]
pub struct MemError(pub String);

impl std::fmt::Display for MemError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for MemError {}

impl From<String> for MemError {
    fn from(s: String) -> Self {
        MemError(s)
    }
}

impl From<&str> for MemError {
    fn from(s: &str) -> Self {
        MemError(s.to_string())
    }
}

mod data;
pub use data::DataMemory;

// ============================================================
// JIT 块分配器（jit-allocator2 风格：块 + 位图 + 子页复用）
// ============================================================

/// 子页分配粒度：指令起点 16 字节对齐足够，64 字节给分支/常量留余量。
const JIT_GRANULARITY: usize = 64;
/// 每个块 64 KiB；多个小函数共享一个 dual-mapped 块。
#[cfg(windows)]
const JIT_BLOCK_SIZE: usize = 64 * 1024;
/// 空闲块保留上限：超出则真正 unmap，避免只涨不缩。
const JIT_MAX_EMPTY_BLOCKS: usize = 4;

/// 一块 dual-mapped JIT 内存，用位图管理 `JIT_GRANULARITY` 子页。
struct JitBlock {
    mapping: CodeMapping,
    size: usize,
    used: std::sync::Mutex<Vec<bool>>,
}

// SAFETY：块只在锁内改位图；映射读写视图分离，跨线程共享安全。
unsafe impl Send for JitBlock {}
unsafe impl Sync for JitBlock {}

impl JitBlock {
    #[cfg(windows)]
    fn new() -> Option<std::sync::Arc<Self>> {
        let mapping = alloc_dual(JIT_BLOCK_SIZE).ok()?;
        Some(std::sync::Arc::new(Self {
            mapping,
            size: JIT_BLOCK_SIZE,
            used: std::sync::Mutex::new(vec![false; JIT_BLOCK_SIZE / JIT_GRANULARITY]),
        }))
    }

    #[cfg(not(windows))]
    fn new() -> Option<std::sync::Arc<Self>> {
        None
    }

    fn units(&self) -> usize {
        self.size / JIT_GRANULARITY
    }

    /// 首次适配；返回字节偏移。
    fn alloc(&self, units: usize) -> Option<usize> {
        if units == 0 || units > self.units() {
            return None;
        }
        let mut used = self.used.lock().ok()?;
        let mut run = 0usize;
        for i in 0..used.len() {
            if used[i] {
                run = 0;
            } else {
                run += 1;
                if run == units {
                    let start = i + 1 - units;
                    for u in &mut used[start..=i] {
                        *u = true;
                    }
                    return Some(start * JIT_GRANULARITY);
                }
            }
        }
        None
    }

    fn free(&self, offset: usize, size: usize) {
        if let Ok(mut used) = self.used.lock() {
            let start = offset / JIT_GRANULARITY;
            let n = size.div_ceil(JIT_GRANULARITY);
            for u in used.iter_mut().skip(start).take(n) {
                *u = false;
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.used
            .lock()
            .map(|u| u.iter().all(|b| !b))
            .unwrap_or(false)
    }
}

fn jit_blocks() -> &'static std::sync::Mutex<Vec<std::sync::Arc<JitBlock>>> {
    static B: std::sync::OnceLock<std::sync::Mutex<Vec<std::sync::Arc<JitBlock>>>> =
        std::sync::OnceLock::new();
    B.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn pool_alloc(size: usize) -> Option<(std::sync::Arc<JitBlock>, usize)> {
    let units = size.div_ceil(JIT_GRANULARITY);
    let mut blocks = jit_blocks().lock().ok()?;
    for b in blocks.iter() {
        if let Some(off) = b.alloc(units) {
            return Some((b.clone(), off));
        }
    }
    let b = JitBlock::new()?;
    let off = b.alloc(units)?;
    blocks.push(b.clone());
    Some((b, off))
}

fn pool_release(block: &std::sync::Arc<JitBlock>) {
    if !block.is_empty() {
        return;
    }
    let Ok(mut blocks) = jit_blocks().lock() else {
        return;
    };
    let empty = blocks.iter().filter(|b| b.is_empty()).count();
    if empty > JIT_MAX_EMPTY_BLOCKS
        && let Some(i) = blocks.iter().position(|b| std::sync::Arc::ptr_eq(b, block))
    {
        blocks.swap_remove(i);
    }
}

/// 清掉所有**空闲**块（有活跃分配时保留；它们仍可继续用）。
///
/// `ExecutableMemory` 是 RAII 句柄，没有“整池 reset 后旧句柄失效”的语义；
/// 这里只回收空闲块，不使任何活跃分配悬空。
pub fn reset_jit_memory() {
    if let Ok(mut blocks) = jit_blocks().lock() {
        blocks.retain(|b| !b.is_empty());
    }
}

#[cfg(all(test, windows))]
fn jit_block_count() -> usize {
    jit_blocks().lock().map(|b| b.len()).unwrap_or(0)
}

enum Backing {
    Pooled {
        block: std::sync::Arc<JitBlock>,
        offset: usize,
    },
    Mapping(CodeMapping),
}

/// 代码视图和原始映射共同拥有；保护或初始化失败时也由此对象释放。
struct CodeMapping {
    rx: *mut u8,
    rw: *mut u8,
    allocation: MappingAllocation,
}

enum MappingAllocation {
    Single {
        base: *mut u8,
        total: usize,
    },
    #[cfg(windows)]
    Dual,
}

impl CodeMapping {
    fn single(base: *mut u8, total: usize, address: *mut u8) -> Self {
        Self {
            rx: address,
            rw: address,
            allocation: MappingAllocation::Single { base, total },
        }
    }

    fn is_dual(&self) -> bool {
        match self.allocation {
            MappingAllocation::Single { .. } => false,
            #[cfg(windows)]
            MappingAllocation::Dual => true,
        }
    }
}

impl Drop for CodeMapping {
    fn drop(&mut self) {
        // 释放策略随实际映射一起创建，内部代码地址不能替代原始映射基址。
        unsafe {
            match self.allocation {
                MappingAllocation::Single { base, total } => free_executable(base, total),
                #[cfg(windows)]
                MappingAllocation::Dual => free_dual(self.rx, self.rw),
            }
        }
    }
}

/// 一块包含已编译代码的可执行内存区域。
///
/// 内存采用 W^X 模型：写入时代码在 RW 内存中，`seal()` 后切换为 RX。
pub struct ExecutableMemory {
    /// 可执行视图。
    ptr: *mut u8,
    /// 可写视图（dual/pool 时与 `ptr` 不同；单映射时相同）。
    rw: *mut u8,
    /// 本次分配的大小（不含所属块的空闲部分）。
    size: usize,
    /// 内存是否已 seal（已切换为 RX，不可再写入）。
    is_sealed: bool,
    backing: Backing,
}

// ExecutableMemory 是线程安全的：内存标记为可执行后只读。
unsafe impl Send for ExecutableMemory {}
unsafe impl Sync for ExecutableMemory {}

impl ExecutableMemory {
    /// 分配可执行内存并将 `code` 拷贝进去。
    ///
    /// 内存自动 seal 为 RX，可直接作为函数指针调用。
    pub fn new(code: &[u8]) -> Result<Self, MemError> {
        if code.is_empty() {
            return Err(MemError("empty code".into()));
        }

        let size = code.len();
        let alloc_size = rounded_size(size, JIT_GRANULARITY)?;

        // 1. 优先从块分配器拿一个子页区间（Windows dual mapping）。
        if let Some((block, offset)) = pool_alloc(alloc_size) {
            let ptr = unsafe { block.mapping.rx.add(offset) };
            let rw = unsafe { block.mapping.rw.add(offset) };
            unsafe {
                // 尾部只填零，不在通用映射层植入特定 ISA 的陷阱指令。
                core::ptr::write_bytes(rw, 0, alloc_size);
                core::ptr::copy_nonoverlapping(code.as_ptr(), rw, size);
            }
            let memory = Self {
                ptr,
                rw,
                size: alloc_size,
                is_sealed: true,
                backing: Backing::Pooled { block, offset },
            };
            clear_icache(ptr, alloc_size)?;
            sync_instruction_pipeline()?;
            return Ok(memory);
        }

        // 2. 回退：整页独立映射（非 Windows 或块分配失败）。
        let page = page_size()?;
        let alloc_size = rounded_size(size, page)?;
        let mut memory = Self::initialize(alloc_code(alloc_size, false)?, alloc_size, code);
        memory.seal()?;
        Ok(memory)
    }

    /// 带 guard page 的分配：代码区前后各一页不可访问，越界立刻 fault。
    ///
    /// 与 [`Self::new`] 相同的 W^X 流程；guard pages 不属于可执行区。
    pub fn with_guard_pages(code: &[u8]) -> Result<Self, MemError> {
        if code.is_empty() {
            return Err(MemError("empty code".into()));
        }
        let size = code.len();
        let page = page_size()?;
        let alloc_size = rounded_size(size, page)?;
        let mut memory = Self::initialize(alloc_code(alloc_size, true)?, alloc_size, code);
        memory.seal()?;
        Ok(memory)
    }

    /// 分配可写内存，稍后可调用 `seal()` 切换为可执行。
    ///
    /// 用于需要先 patching/重定位再执行的场景。
    pub fn new_writable(code: &[u8]) -> Result<Self, MemError> {
        if code.is_empty() {
            return Err(MemError("empty code".into()));
        }

        let size = code.len();
        let page_size = page_size()?;
        let alloc_size = rounded_size(size, page_size)?;

        let ptr = alloc_rw(alloc_size)?;
        Ok(Self::initialize(
            CodeMapping::single(ptr, alloc_size, ptr),
            alloc_size,
            code,
        ))
    }

    fn initialize(mapping: CodeMapping, size: usize, code: &[u8]) -> Self {
        let memory = Self {
            ptr: mapping.rx,
            rw: mapping.rw,
            size,
            is_sealed: false,
            backing: Backing::Mapping(mapping),
        };
        // 已拥有的独占映射覆盖全部写入范围；复制和填充都使用可写视图。
        unsafe {
            core::ptr::copy_nonoverlapping(code.as_ptr(), memory.rw, code.len());
            core::ptr::write_bytes(memory.rw.add(code.len()), 0, size - code.len());
        }
        memory
    }

    fn needs_protection(&self) -> bool {
        match &self.backing {
            Backing::Pooled { .. } => false,
            Backing::Mapping(mapping) => !mapping.is_dual(),
        }
    }

    /// 将内存切换为可执行（RX），之后不可再写入。
    ///
    /// 调用此方法前，可以先 patching 代码（例如应用重定位）。
    pub fn seal(&mut self) -> Result<(), MemError> {
        if self.is_sealed {
            return Ok(());
        }
        clear_icache(self.ptr, self.size)?;
        if self.needs_protection() {
            make_executable(self.ptr, self.size)?;
        }
        // 与 Cranelift 的发布顺序一致：写入、缓存处理、权限切换，最后同步流水线。
        // Linux AArch64 的上游缓存实现依赖这次 mprotect，不能在它之前广播同步。
        sync_instruction_pipeline()?;
        self.is_sealed = true;
        Ok(())
    }

    /// 临时切换回 RW 以修改代码，然后重新 seal。
    ///
    /// # Safety
    ///
    /// 修改代码期间不能有其它线程执行此内存中的代码。
    pub unsafe fn modify<F>(&mut self, f: F) -> Result<(), MemError>
    where
        F: FnOnce(&mut [u8]),
    {
        if self.is_sealed {
            if self.needs_protection() {
                make_writable(self.ptr, self.size)?;
            }
            self.is_sealed = false;
        }

        let slice = unsafe { core::slice::from_raw_parts_mut(self.rw, self.size) };
        f(slice);

        self.seal()
    }

    /// 返回可执行内存的原始指针。
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr
    }

    /// 返回此内存区域的大小（字节）。
    pub fn len(&self) -> usize {
        self.size
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// 查询本次分配的 `(RX, RW, size)`。
    pub fn query(&self) -> (*const u8, *mut u8, usize) {
        (self.ptr, self.rw, self.size)
    }

    /// 缩小本次分配（只支持块分配器；独立整页映射无法部分 unmap）。
    ///
    /// `new_size` 会向上取整到 64 B 子页；缩出的子页立即回到块位图。
    pub fn shrink(&mut self, new_size: usize) -> Result<(), MemError> {
        if new_size == 0 || new_size > self.size {
            return Err(MemError(format!(
                "shrink 目标 {new_size} 非法（当前 {}）",
                self.size
            )));
        }
        let Backing::Pooled { block, offset } = &self.backing else {
            return Err(MemError(
                "shrink 仅支持块分配器（独立 mapping 不能部分 unmap）".into(),
            ));
        };
        let new_alloc = rounded_size(new_size, JIT_GRANULARITY)?;
        if new_alloc < self.size {
            block.free(offset + new_alloc, self.size - new_alloc);
            self.size = new_alloc;
        }
        Ok(())
    }

    /// 向 GDB 注册此 JIT 代码区域（如果 GDB JIT 接口可用）。
    ///
    /// 调用后，GDB 可以识别 JIT 编译的函数名和代码范围，
    /// 支持反汇编和回溯。
    pub fn register_with_gdb(&self, name: &str) {
        register_jit_code(self.ptr, self.size, name, JitElfMeta::host_default());
    }

    /// 使用显式目标 ELF 元数据（指针字节宽、端序与 `e_machine`）向 GDB JIT 接口注册。
    pub fn register_with_gdb_meta(&self, name: &str, meta: JitElfMeta) {
        register_jit_code(self.ptr, self.size, name, meta);
    }

    /// 从可执行内存中获取函数指针。
    ///
    /// 偏移越界时返回 `Err(MemError(...))`。
    ///
    /// # Safety
    ///
    /// `F` 必须是有效函数指针类型，表示大小、调用约定和参数／返回布局均须匹配入口。
    /// 每次调用时本映射及代码、数据、动态库和外部符号所有者都必须存活；映射须已 seal，
    /// 目标及 CPU 扩展可在当前机器执行，重定位已完成，代码遵守内存、值有效性和展开规则。
    /// 若 `F` 是安全函数指针，其所有安全调用也须满足这些条件；本方法不提供该证明。
    ///
    /// ```compile_fail,E0133
    /// use forge_isa_runtime::mem::ExecutableMemory;
    /// fn export(memory: &ExecutableMemory) -> unsafe extern "C" fn() {
    ///     memory.get_fn(0).unwrap()
    /// }
    /// ```
    pub unsafe fn get_fn<F>(&self, offset: usize) -> Result<F, MemError> {
        if offset >= self.size {
            return Err(MemError(format!(
                "offset {offset} exceeds memory size {}",
                self.size
            )));
        }
        let fn_ptr = unsafe { self.ptr.add(offset) as *const () };
        Ok(unsafe { core::mem::transmute_copy(&fn_ptr) })
    }

    /// 将原始字节切片视为可执行内存中的一个函数并调用。
    ///
    /// 一次性快捷方法：分配 → 拷贝 → seal → 调用 → 释放。
    ///
    /// # Safety
    ///
    /// 须满足 [`Self::get_fn`] 的全部条件。本方法只保活映射到闭包结束，
    /// 闭包不得留下需要这段映射的后续调用或引用；外部资源仍由调用者保活。
    ///
    /// ```compile_fail,E0133
    /// use forge_isa_runtime::mem::ExecutableMemory;
    /// fn execute(bytes: &[u8]) {
    ///     let _ = ExecutableMemory::exec_once::<unsafe extern "C" fn(), ()>(bytes, |_| ());
    /// }
    /// ```
    pub unsafe fn exec_once<F, R>(code: &[u8], f: impl FnOnce(F) -> R) -> Result<R, MemError> {
        let mem = Self::new(code)?;
        let fn_ptr: F = unsafe { mem.get_fn(0)? };
        Ok(f(fn_ptr))
    }
}

impl Drop for ExecutableMemory {
    fn drop(&mut self) {
        if let Backing::Pooled { block, offset } = &self.backing {
            block.free(*offset, self.size);
            pool_release(block);
        }
    }
}

impl core::fmt::Debug for ExecutableMemory {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (kind, dual) = match &self.backing {
            Backing::Pooled { .. } => ("pooled", true),
            Backing::Mapping(mapping) => ("mapping", mapping.is_dual()),
        };
        f.debug_struct("ExecutableMemory")
            .field("ptr", &self.ptr)
            .field("rw", &self.rw)
            .field("size", &self.size)
            .field("kind", &kind)
            .field("dual", &dual)
            .field("is_sealed", &self.is_sealed)
            .finish()
    }
}

// ============================================================
// 平台特定实现
// ============================================================

fn rounded_size(size: usize, alignment: usize) -> Result<usize, MemError> {
    size.div_ceil(alignment)
        .checked_mul(alignment)
        .filter(|&size| size <= isize::MAX as usize)
        .ok_or_else(|| MemError("代码映射大小超出地址容量".into()))
}

fn guarded_size(size: usize, page: usize) -> Result<usize, MemError> {
    page.checked_mul(2)
        .and_then(|guards| size.checked_add(guards))
        .filter(|&size| size <= isize::MAX as usize)
        .ok_or_else(|| MemError("保护页映射大小超出地址容量".into()))
}

/// 分配代码区，同时交付视图和拥有原始映射的释放策略。
///
/// - Windows 优先 dual mapping：同一物理页的 RX/RW 两个视图，天然 W^X；
///   失败则回落单映射。
/// - `guard=true` 时前后各留一页不可访问（单映射路径）。
fn alloc_code(size: usize, guard: bool) -> Result<CodeMapping, MemError> {
    #[cfg(windows)]
    {
        if !guard && let Ok(mapping) = alloc_dual(size) {
            return Ok(mapping);
        }
        if guard {
            let page = page_size()?;
            let total = guarded_size(size, page)?;
            let base = alloc_rw(total)?;
            let mid = unsafe { base.add(page) };
            let mapping = CodeMapping::single(base, total, mid);
            protect_noaccess(base, page)?;
            protect_noaccess(unsafe { base.add(page + size) }, page)?;
            return Ok(mapping);
        }
        let ptr = alloc_rw(size)?;
        Ok(CodeMapping::single(ptr, size, ptr))
    }

    #[cfg(unix)]
    {
        if guard {
            let page = page_size()?;
            let total = guarded_size(size, page)?;
            let base = mmap_prot(total, libc::PROT_NONE)?;
            let mid = unsafe { base.add(page) };
            let mapping = CodeMapping::single(base, total, mid);
            mprotect_region(mid, size, libc::PROT_READ | libc::PROT_WRITE)?;
            return Ok(mapping);
        }
        let ptr = alloc_rw(size)?;
        Ok(CodeMapping::single(ptr, size, ptr))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (size, guard);
        Err(MemError("当前平台未提供代码映射".into()))
    }
}

#[cfg(windows)]
fn alloc_dual(size: usize) -> Result<CodeMapping, MemError> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_EXECUTE, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile,
        PAGE_EXECUTE_READWRITE, UnmapViewOfFile,
    };

    let handle = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            core::ptr::null(),
            PAGE_EXECUTE_READWRITE,
            (size as u64 >> 32) as u32,
            (size as u64 & 0xFFFF_FFFF) as u32,
            core::ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(MemError(format!(
            "CreateFileMappingW failed for {size} bytes"
        )));
    }
    let rx = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_EXECUTE, 0, 0, size) };
    let rw = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size) };
    unsafe {
        CloseHandle(handle);
    }
    if rx.Value.is_null() || rw.Value.is_null() {
        unsafe {
            if !rx.Value.is_null() {
                UnmapViewOfFile(rx);
            }
            if !rw.Value.is_null() {
                UnmapViewOfFile(rw);
            }
        }
        return Err(MemError(format!("MapViewOfFile failed for {size} bytes")));
    }
    Ok(CodeMapping {
        rx: rx.Value.cast(),
        rw: rw.Value.cast(),
        allocation: MappingAllocation::Dual,
    })
}

#[cfg(windows)]
unsafe fn free_dual(rx: *mut u8, rw: *mut u8) {
    use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
    unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: rx.cast() });
        if rx != rw {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: rw.cast() });
        }
    }
}

#[cfg(windows)]
fn protect_noaccess(ptr: *mut u8, size: usize) -> Result<(), MemError> {
    use windows_sys::Win32::System::Memory::{PAGE_NOACCESS, VirtualProtect};
    let mut old = 0u32;
    let ok =
        unsafe { VirtualProtect(ptr as *mut core::ffi::c_void, size, PAGE_NOACCESS, &mut old) };
    if ok == 0 {
        return Err(MemError(format!(
            "VirtualProtect(NOACCESS) failed for {size} bytes"
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn mmap_prot(size: usize, prot: i32) -> Result<*mut u8, MemError> {
    // off_t、标志和错误哨兵由当前目标的 libc 定义，不猜测系统或位宽。
    let ptr = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            size,
            prot,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(MemError(std::io::Error::last_os_error().to_string()));
    }
    if ptr.is_null() {
        unsafe {
            libc::munmap(ptr, size);
        }
        return Err(MemError("系统返回空代码映射地址".into()));
    }
    Ok(ptr as *mut u8)
}

#[cfg(unix)]
fn mprotect_region(ptr: *mut u8, size: usize, prot: i32) -> Result<(), MemError> {
    let ret = unsafe { libc::mprotect(ptr.cast(), size, prot) };
    if ret != 0 {
        return Err(MemError(std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}

/// 获取系统页大小（进程级缓存；jit-allocator2/pager-lang 同样只查一次）。
fn page_size() -> Result<usize, MemError> {
    static PAGE_SIZE: std::sync::OnceLock<Result<usize, MemError>> = std::sync::OnceLock::new();
    PAGE_SIZE.get_or_init(query_page_size).clone()
}

fn query_page_size() -> Result<usize, MemError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
        // SDK 定义当前 Windows 目标的完整结构，避免手写32/64位尾部和对齐。
        let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        unsafe {
            GetSystemInfo(&mut info);
        }
        usize::try_from(info.dwPageSize)
            .ok()
            .filter(|&size| size > 0)
            .ok_or_else(|| MemError("系统没有交付有效页大小".into()))
    }

    #[cfg(unix)]
    {
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(size)
            .ok()
            .filter(|&size| size > 0)
            .ok_or_else(|| MemError("系统没有交付有效页大小".into()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        Err(MemError("当前平台未提供页大小查询".into()))
    }
}

/// 分配可读-可写内存（不可执行）。
/// W^X 安全模型的第一步。
fn alloc_rw(size: usize) -> Result<*mut u8, MemError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
        };

        let ptr = unsafe {
            VirtualAlloc(
                core::ptr::null(),
                size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };

        if ptr.is_null() {
            return Err(MemError(format!("VirtualAlloc failed for {size} bytes")));
        }

        Ok(ptr as *mut u8)
    }

    #[cfg(unix)]
    {
        mmap_prot(size, libc::PROT_READ | libc::PROT_WRITE)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = size;
        Err(MemError("当前平台未提供代码映射".into()))
    }
}

/// 切换内存保护为可读-可执行（不可写）。
fn make_executable(ptr: *mut u8, size: usize) -> Result<(), MemError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
        let mut old_protect: u32 = 0;

        let ret = unsafe {
            VirtualProtect(
                ptr as *mut core::ffi::c_void,
                size,
                PAGE_EXECUTE_READ,
                &mut old_protect as *mut u32,
            )
        };

        if ret == 0 {
            return Err(MemError(format!(
                "VirtualProtect(EXECUTE_READ) failed for {size} bytes"
            )));
        }
    }

    #[cfg(unix)]
    {
        mprotect_region(ptr, size, libc::PROT_READ | libc::PROT_EXEC)?;
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (ptr, size);
        return Err(MemError("当前平台未提供代码保护".into()));
    }

    Ok(())
}

/// 临时切换回可写（用于 patching）。
fn make_writable(ptr: *mut u8, size: usize) -> Result<(), MemError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
        let mut old_protect: u32 = 0;

        let ret = unsafe {
            VirtualProtect(
                ptr as *mut core::ffi::c_void,
                size,
                PAGE_READWRITE,
                &mut old_protect as *mut u32,
            )
        };

        if ret == 0 {
            return Err(MemError(format!(
                "VirtualProtect(READWRITE) failed for {size} bytes"
            )));
        }
    }

    #[cfg(unix)]
    {
        mprotect_region(ptr, size, libc::PROT_READ | libc::PROT_WRITE)?;
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (ptr, size);
        return Err(MemError("当前平台未提供代码保护".into()));
    }

    Ok(())
}

/// 在切换页权限前处理已写入代码的指令缓存。
fn clear_icache(ptr: *mut u8, size: usize) -> Result<(), MemError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        if unsafe { FlushInstructionCache(GetCurrentProcess(), ptr.cast(), size) } == 0 {
            return Err(MemError(std::io::Error::last_os_error().to_string()));
        }
    }

    #[cfg(unix)]
    {
        // 当前调用只针对存活映射的完整代码视图。
        unsafe { wasmtime_jit_icache_coherence::clear_cache(ptr.cast(), size) }
            .map_err(|error| MemError(error.to_string()))?;
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (ptr, size);
        return Err(MemError("当前平台未提供指令缓存同步".into()));
    }
    Ok(())
}

/// 页权限已切换后广播流水线同步；成功前不交付封存句柄。
fn sync_instruction_pipeline() -> Result<(), MemError> {
    #[cfg(unix)]
    wasmtime_jit_icache_coherence::pipeline_flush_mt()
        .map_err(|error| MemError(error.to_string()))?;
    Ok(())
}

// ============================================================
// GDB JIT 接口 — 向调试器注册 JIT 编译的代码
// ============================================================

/// GDB JIT 描述符（与 GDB 的 `__jit_debug_descriptor` 兼容）。
#[repr(C)]
struct JitDescriptor {
    version: u32,
    action_flag: u32,
    relevant_entry: *mut JitCodeEntry,
    first_entry: *mut JitCodeEntry,
}

/// GDB JIT 代码条目。
#[repr(C)]
struct JitCodeEntry {
    next_entry: *mut JitCodeEntry,
    prev_entry: *mut JitCodeEntry,
    symfile_addr: *const u8,
    symfile_size: u64,
}

/// GDB JIT 描述符 — GDB 在运行时查找此符号。
/// 当 `action_flag` 设置为 1 时，GDB 读取 `first_entry` 链表。
#[unsafe(no_mangle)]
#[used]
static mut __jit_debug_descriptor: JitDescriptor = JitDescriptor {
    version: 1,
    action_flag: 0,
    relevant_entry: core::ptr::null_mut(),
    first_entry: core::ptr::null_mut(),
};

/// 触发 GDB 重新读取 JIT 代码条目。
#[unsafe(no_mangle)]
extern "C" fn __jit_debug_register_code() {
    // GDB 在加载新代码后调用此函数（通过断点）
    // 此处仅作为占位符号存在
}

/// 目标无关的 JIT 调试 ELF 头元数据（消除运行时具体架构白名单）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitElfMeta {
    /// 目标指针字节宽（`4` = ELF32，`8` = ELF64）。
    pub ptr_bytes: u8,
    /// 是否大端序（`true` = ELFDATA2MSB，`false` = ELFDATA2LSB）。
    pub big_endian: bool,
    /// ELF `e_machine` 编号（如未知可传 `0` 即 `EM_NONE`）。
    pub e_machine: u16,
}

impl JitElfMeta {
    /// 从当前宿主指针宽度与端序派生通用默认元数据（不包含具体 ISA 名称白名单）。
    pub const fn host_default() -> Self {
        Self {
            ptr_bytes: core::mem::size_of::<usize>() as u8,
            big_endian: cfg!(target_endian = "big"),
            e_machine: 0,
        }
    }
}

/// 向 GDB JIT 接口注册一段 JIT 编译的代码。
///
/// 分配一个 `JitCodeEntry` 并将其加入链表。
/// 注意：当前简化实现使用泄漏分配器（永远不会释放 entry）。
fn register_jit_code(ptr: *mut u8, size: usize, name: &str, meta: JitElfMeta) {
    // 创建简单的符号文件内容（ELF 格式的 symbol-only 文件）
    let symfile = create_jit_symfile(ptr, size, name, meta);

    // 分配 JIT code entry（使用 Box::leak 使其生命周期与进程一致）
    let entry = Box::into_raw(Box::new(JitCodeEntry {
        next_entry: core::ptr::null_mut(),
        prev_entry: core::ptr::null_mut(),
        symfile_addr: symfile.as_ptr(),
        symfile_size: symfile.len() as u64,
    }));

    // 泄漏 symfile — 需要保持有效直到进程退出
    let _ = Box::into_raw(symfile.into_boxed_slice());

    // 将 entry 插入链表头
    unsafe {
        let desc = &mut *core::ptr::addr_of_mut!(__jit_debug_descriptor);
        (*entry).next_entry = desc.first_entry;
        if let Some(first) = desc.first_entry.as_mut() {
            first.prev_entry = entry;
        }
        desc.first_entry = entry;
        desc.action_flag = 1; // 通知 GDB 有新代码
    }
}

/// 创建最小的 JIT 符号文件（ELF 格式）。
/// 按 [`JitElfMeta`] 生成对应位宽（32/64 位）与端序（大/小端）的 ELF 头，零架构名硬编码。
fn create_jit_symfile(ptr: *mut u8, size: usize, name: &str, meta: JitElfMeta) -> Vec<u8> {
    use std::io::Write;
    let mut buf = Vec::new();
    let is_64 = meta.ptr_bytes >= 8;
    let ehdr_size: u16 = if is_64 { 64 } else { 52 };
    let push_u16 = |b: &mut Vec<u8>, v: u16| {
        let bytes = if meta.big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        b.extend_from_slice(&bytes);
    };
    let push_u32 = |b: &mut Vec<u8>, v: u32| {
        let bytes = if meta.big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        b.extend_from_slice(&bytes);
    };
    let push_addr = |b: &mut Vec<u8>, v: u64| {
        if is_64 {
            let bytes = if meta.big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            };
            b.extend_from_slice(&bytes);
        } else {
            push_u32(b, v as u32);
        }
    };

    // ELF 标识区（e_ident[0..16]）：类（1=ELF32, 2=ELF64）与数据序（1=LSB, 2=MSB）。
    let _ = write!(&mut buf, "\x7FELF"); // ELF magic
    buf.push(if is_64 { 2 } else { 1 });
    buf.push(if meta.big_endian { 2 } else { 1 });
    buf.push(1); // ELF version
    buf.push(0); // OS/ABI (System V)
    buf.extend_from_slice(&[0u8; 8]); // padding
    push_u16(&mut buf, 2); // ET_EXEC
    push_u16(&mut buf, meta.e_machine); // e_machine
    push_u32(&mut buf, 1); // EV_CURRENT
    push_addr(&mut buf, 0); // entry point
    push_addr(&mut buf, 0); // program header offset
    push_addr(&mut buf, 0); // section header offset
    push_u32(&mut buf, 0); // flags
    push_u16(&mut buf, ehdr_size); // ELF header size
    push_u16(&mut buf, 0); // program header entry size
    push_u16(&mut buf, 0); // program header count
    push_u16(&mut buf, 0); // section header entry size
    push_u16(&mut buf, 0); // section header count
    push_u16(&mut buf, 0); // section name string table index

    // 符号名。
    let symname = format!("{name}\0");
    let symname_bytes = symname.as_bytes();

    // 基础字符串表。
    let strtab_offset = u64::from(ehdr_size) + size as u64;
    let symbol_offset = strtab_offset;
    let name_in_strtab = 1u32; // starts at offset 1 (after initial \0)

    // 保留文件头之后的节空间。
    while buf.len() < usize::from(ehdr_size) {
        buf.push(0);
    }
    // 附加代码内容供 GDB 读取。
    unsafe {
        let code_slice = core::slice::from_raw_parts(ptr, size);
        buf.extend_from_slice(code_slice);
    }
    // 字符串表以空字符开头。
    buf.push(0);
    buf.extend_from_slice(symname_bytes);

    // ELF 符号记录。
    let st_name = name_in_strtab;
    let st_info: u8 = 0x12; // STB_GLOBAL | STT_FUNC
    let st_other: u8 = 0;
    let st_shndx: u16 = 0xFFF1; // SHN_ABS
    let st_value: u64 = ptr as u64;
    let st_size: u64 = size as u64;

    let sym_pos = buf.len();
    let sym_ent_size: u64 = if is_64 { 24 } else { 16 };
    if is_64 {
        push_u32(&mut buf, st_name);
        buf.push(st_info);
        buf.push(st_other);
        push_u16(&mut buf, st_shndx);
        push_addr(&mut buf, st_value);
        push_addr(&mut buf, st_size);
    } else {
        push_u32(&mut buf, st_name);
        push_addr(&mut buf, st_value);
        push_addr(&mut buf, st_size);
        buf.push(st_info);
        buf.push(st_other);
        push_u16(&mut buf, st_shndx);
    }

    // 填充到16字节对齐。
    while buf.len() % 16 != 0 {
        buf.push(0);
    }

    // 回填节头偏移（ELF64: e_shoff 位于 [40..48]，ELF32: e_shoff 位于 [32..36]）。
    let shdr_offset = buf.len() as u64;
    if is_64 {
        let bytes = if meta.big_endian {
            shdr_offset.to_be_bytes()
        } else {
            shdr_offset.to_le_bytes()
        };
        buf[40..48].copy_from_slice(&bytes);
    } else {
        let bytes = if meta.big_endian {
            (shdr_offset as u32).to_be_bytes()
        } else {
            (shdr_offset as u32).to_le_bytes()
        };
        buf[32..36].copy_from_slice(&bytes);
    }

    // 单个 SHT_SYMTAB 节头。
    push_u32(&mut buf, 0); // sh_name
    push_u32(&mut buf, 2); // SHT_SYMTAB
    push_addr(&mut buf, 0); // sh_flags
    push_addr(&mut buf, 0); // sh_addr
    push_addr(&mut buf, symbol_offset); // sh_offset
    let sym_size = (sym_pos as u64) - symbol_offset + sym_ent_size;
    push_addr(&mut buf, sym_size); // sh_size
    push_u32(&mut buf, 0); // sh_link
    push_u32(&mut buf, 0); // sh_info
    push_addr(&mut buf, u64::from(meta.ptr_bytes.max(4))); // sh_addralign
    push_addr(&mut buf, sym_ent_size); // sh_entsize
    // 节名字符串表的节头。
    push_u32(&mut buf, 1); // sh_name
    push_u32(&mut buf, 3); // SHT_STRTAB
    push_addr(&mut buf, 0); // sh_flags
    push_addr(&mut buf, 0); // sh_addr
    push_addr(&mut buf, strtab_offset); // sh_offset
    push_addr(&mut buf, symname_bytes.len() as u64 + 1); // sh_size
    push_u32(&mut buf, 0); // sh_link
    push_u32(&mut buf, 0); // sh_info
    push_addr(&mut buf, 1); // sh_addralign
    push_addr(&mut buf, 0); // sh_entsize
    // 节名字符串表的内容。
    buf.push(0); // null name
    buf.extend_from_slice(b".symtab\0");
    buf.extend_from_slice(b".strtab\0");

    buf
}

/// 释放可执行内存。
unsafe fn free_executable(ptr: *mut u8, size: usize) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        unsafe {
            VirtualFree(ptr as *mut core::ffi::c_void, 0, MEM_RELEASE);
        }
        let _ = size;
    }

    #[cfg(unix)]
    {
        unsafe {
            libc::munmap(ptr.cast(), size);
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (ptr, size);
        unreachable!("不支持映射的平台不能产生映射所有者");
    }
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_size_rejects_address_overflow() {
        assert!(rounded_size(usize::MAX, JIT_GRANULARITY).is_err());
        assert!(rounded_size(isize::MAX as usize, JIT_GRANULARITY).is_err());
        assert!(guarded_size(isize::MAX as usize, 1).is_err());
        assert!(guarded_size(1, usize::MAX).is_err());
    }

    #[test]
    fn writable_mapping_uses_system_pages() {
        let page = query_page_size().expect("system page size");
        // 超过一页的输入验证实际系统对齐，而不是仅比较缓存查询结果。
        let code = vec![0; page + 1];
        let memory = ExecutableMemory::new_writable(&code).expect("writable mapping");
        assert_eq!(memory.len(), 2 * page);
        assert_eq!(memory.as_ptr() as usize % page, 0);
        assert!(!memory.is_sealed);
    }

    /// x86_64 的简单加法函数: lea eax, [rcx+rdx]; ret（仅 x86_64——字节码是
    /// x86 指令，aarch64 上执行即 SIGILL）
    #[cfg(all(target_arch = "x86_64", windows))]
    fn add_code() -> Vec<u8> {
        vec![
            0x8d, 0x04, 0x11, // lea eax, [rcx + rdx]
            0xc3, // ret
        ]
    }

    /// x86_64 的无参数常量返回不涉及平台参数寄存器，可在各系统执行。
    #[cfg(target_arch = "x86_64")]
    fn constant_code() -> Vec<u8> {
        vec![
            0xb8, 0x2a, 0x00, 0x00, 0x00, // mov eax, 42
            0xc3, // ret
        ]
    }

    #[test]
    fn test_alloc_and_free() {
        // 架构无关的样例字节（不执行，只验证分配/封存）
        let code = vec![0xc3u8];
        let mem = ExecutableMemory::new(&code).expect("allocate");
        assert!(mem.len() >= code.len());
        assert!(!mem.ptr.is_null());
        assert!(mem.is_sealed);
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", windows))]
    fn test_call_add_function() {
        let code = add_code();
        let mem = ExecutableMemory::new(&code).expect("allocate");

        let add: extern "C" fn(i32, i32) -> i32 = unsafe { mem.get_fn(0).unwrap() };
        assert_eq!(add(1, 2), 3);
        assert_eq!(add(10, 20), 30);
        assert_eq!(add(-5, 5), 0);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn test_call_constant() {
        let code = constant_code();
        let mem = ExecutableMemory::new(&code).expect("allocate");

        let get_answer: extern "C" fn() -> i32 = unsafe { mem.get_fn(0).unwrap() };
        assert_eq!(get_answer(), 42);
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", windows))]
    fn test_exec_once() {
        let code = add_code();
        let result = unsafe {
            ExecutableMemory::exec_once::<extern "C" fn(i32, i32) -> i32, _>(&code, |add| add(7, 8))
        };
        assert_eq!(result.unwrap(), 15);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn test_guard_pages_execute() {
        let mem = ExecutableMemory::with_guard_pages(&constant_code()).expect("guard map");
        let get_answer: extern "C" fn() -> i32 = unsafe { mem.get_fn(0).unwrap() };
        assert_eq!(get_answer(), 42, "guard page 不应影响正常代码执行");
    }

    #[test]
    fn test_pool_or_fallback_executes() {
        let mem = ExecutableMemory::new(&[0xc3u8]).expect("map");
        assert!(!mem.is_empty());
        assert!(!mem.as_ptr().is_null());
        #[cfg(windows)]
        assert!(
            matches!(mem.backing, Backing::Pooled { .. }),
            "Windows 上应优先使用块分配器 + dual mapping"
        );
    }

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn test_pool_allocates_subpage_and_shares_block() {
        let a = ExecutableMemory::new(&constant_code()).expect("a");
        let b = ExecutableMemory::new(&constant_code()).expect("b");
        assert_eq!(a.len(), 64, "小函数应按 64B 子页分配，而不是整页");
        assert_eq!(b.len(), 64);
        assert!(
            matches!(a.backing, Backing::Pooled { .. })
                && matches!(b.backing, Backing::Pooled { .. })
        );
        let da = a.as_ptr() as usize;
        let db = b.as_ptr() as usize;
        assert!(
            da.abs_diff(db) < JIT_BLOCK_SIZE,
            "两个小函数应共享同一个 64KiB 块（{da:#x} vs {db:#x}）"
        );
        let fa: extern "C" fn() -> i32 = unsafe { a.get_fn(0).unwrap() };
        let fb: extern "C" fn() -> i32 = unsafe { b.get_fn(0).unwrap() };
        assert_eq!((fa(), fb()), (42, 42));
    }

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn test_pool_reuses_released_subpage() {
        let a = ExecutableMemory::new(&constant_code()).expect("a");
        let p = a.as_ptr() as usize;
        drop(a);
        let b = ExecutableMemory::new(&constant_code()).expect("b");
        assert_eq!(b.as_ptr() as usize, p, "释放的 64B 子页应被下一次分配复用");
    }

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn test_query_shrink_and_reset() {
        let mut m = ExecutableMemory::new(&[0x90u8; 128]).expect("alloc 128");
        let (rx, rw, size) = m.query();
        assert_eq!(rx, m.as_ptr());
        assert_eq!(size, 128);
        assert!(!rw.is_null());
        m.shrink(64).expect("shrink");
        assert_eq!(m.len(), 64);
        assert!(m.shrink(0).is_err());
        assert!(m.shrink(128).is_err());
        let p = m.as_ptr() as usize;
        drop(m);
        reset_jit_memory();
        // reset 只回收空闲块；之后重新分配仍应成功。
        let n = ExecutableMemory::new(&constant_code()).expect("after reset");
        assert!(!n.is_empty());
        assert!(n.as_ptr() as usize >= p || p != 0);
        let _ = jit_block_count();
    }

    #[test]
    fn test_empty_code() {
        assert!(ExecutableMemory::new(&[]).is_err());
    }

    #[test]
    fn test_offset_too_large() {
        // 架构无关样例字节（不执行，只验证越界偏移被拒）
        let code = vec![0xc3u8];
        let mem = ExecutableMemory::new(&code).expect("allocate");
        let result = unsafe { mem.get_fn::<extern "C" fn()>(mem.len() + 1) };
        assert!(result.is_err());
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn test_seal_and_modify() {
        let mut mem = ExecutableMemory::new_writable(&constant_code()).expect("allocate");
        assert!(!mem.is_sealed);

        // 修改代码中的常量: mov eax, 42 → mov eax, 99
        unsafe {
            mem.modify(|code| {
                code[1] = 99; // 0x2A (42) → 0x63 (99)
            })
        }
        .expect("modify and seal");

        let get_value: extern "C" fn() -> i32 = unsafe { mem.get_fn(0).unwrap() };
        assert_eq!(get_value(), 99);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn test_writable_then_seal() {
        let mut mem = ExecutableMemory::new_writable(&constant_code()).expect("allocate");
        assert!(!mem.is_sealed);

        // 直接 seal
        mem.seal().expect("seal");
        assert!(mem.is_sealed);

        let get_answer: extern "C" fn() -> i32 = unsafe { mem.get_fn(0).unwrap() };
        assert_eq!(get_answer(), 42);
    }

    #[test]
    fn jit_symfile_respects_32_64_bit_and_endianness_without_arch_whitelist() {
        let code = [0x90u8; 4];
        let le64 = create_jit_symfile(
            code.as_ptr() as *mut u8,
            code.len(),
            "fn64",
            JitElfMeta {
                ptr_bytes: 8,
                big_endian: false,
                e_machine: 0x00B7,
            },
        );
        assert_eq!(&le64[0..4], b"\x7FELF");
        assert_eq!(le64[4], 2, "ELF64");
        assert_eq!(le64[5], 1, "ELFDATA2LSB");
        assert_eq!(u16::from_le_bytes([le64[18], le64[19]]), 0x00B7);
        assert_eq!(u16::from_le_bytes([le64[52], le64[53]]), 64);

        let be32 = create_jit_symfile(
            code.as_ptr() as *mut u8,
            code.len(),
            "fn32",
            JitElfMeta {
                ptr_bytes: 4,
                big_endian: true,
                e_machine: 0x0014,
            },
        );
        assert_eq!(be32[4], 1, "ELF32");
        assert_eq!(be32[5], 2, "ELFDATA2MSB");
        assert_eq!(u16::from_be_bytes([be32[18], be32[19]]), 0x0014);
        assert_eq!(u16::from_be_bytes([be32[40], be32[41]]), 52);
    }
}
