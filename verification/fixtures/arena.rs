use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

/// 测试进程内的固定容量堆；分配之后不移动堆，也不复用已分配区间。
/// 不释放单块内存，使默认 realloc 在复制期间始终得到互不重叠的新旧区间。
pub struct Arena<const N: usize> {
    storage: UnsafeCell<[u8; N]>,
    cursor: AtomicUsize,
}

// 安全性：只有成功推进原子游标的调用方才能写入对应区间；底层存储不会被共享引用读取。
unsafe impl<const N: usize> Sync for Arena<N> {}

impl<const N: usize> Arena<N> {
    pub const fn new(start: usize) -> Self {
        Self {
            storage: UnsafeCell::new([0; N]),
            cursor: AtomicUsize::new(start),
        }
    }

    pub fn base_ptr(&self) -> *mut u8 {
        self.storage.get().cast::<u8>()
    }

    /// 预留有效载荷与可选尾部哨兵。失败不消耗游标，也不分配、展开或触发 panic。
    ///
    /// # Safety
    /// 返回区间使用期间不能移动或销毁 arena；调用方只访问其取得的独立区间。
    pub unsafe fn reserve(&self, layout: Layout, guard: usize) -> *mut u8 {
        if layout.size() == 0 {
            return core::ptr::null_mut();
        }
        let base = self.base_ptr();
        let mut cursor = self.cursor.load(Ordering::Relaxed);
        loop {
            let Some(address) = (base as usize).checked_add(cursor) else {
                return core::ptr::null_mut();
            };
            // 对齐的是实际地址；游标从非零偏移开始、堆基址未对齐时同样成立。
            let padding = address.wrapping_neg() & (layout.align() - 1);
            let Some(start) = cursor.checked_add(padding) else {
                return core::ptr::null_mut();
            };
            let Some(end) = start
                .checked_add(layout.size())
                .and_then(|end| end.checked_add(guard))
            else {
                return core::ptr::null_mut();
            };
            if end > N {
                return core::ptr::null_mut();
            }
            match self.cursor.compare_exchange_weak(
                cursor,
                end,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                // 安全性：已核对完整区间在底层数组内；从原指针偏移，保留来源信息。
                Ok(_) => return unsafe { base.add(start) },
                Err(current) => cursor = current,
            }
        }
    }
}

unsafe impl<const N: usize> GlobalAlloc for Arena<N> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { self.reserve(layout, 0) }
    }

    unsafe fn dealloc(&self, _: *mut u8, _: Layout) {
        // arena 的存储随整个测试进程释放；提前复用会破坏扩容及独立分配的契约。
    }
}

pub const GUARD_BYTES: usize = 32;
pub const GUARD_VALUE: u8 = 0xA5;

#[derive(Clone, Copy)]
pub struct Allocation {
    pub pointer: *mut u8,
    pub size: usize,
    pub align: usize,
}

struct Record {
    pointer: AtomicPtr<u8>,
    size: AtomicUsize,
    align: AtomicUsize,
    ready: AtomicBool,
}

impl Record {
    const fn new() -> Self {
        Self {
            pointer: AtomicPtr::new(core::ptr::null_mut()),
            size: AtomicUsize::new(0),
            align: AtomicUsize::new(0),
            ready: AtomicBool::new(false),
        }
    }
}

/// 审计包装与普通分配器共用预留算法；哨兵也占用容量，不会落入下一块有效载荷。
pub struct AuditArena<const N: usize, const SLOTS: usize> {
    arena: Arena<N>,
    count: AtomicUsize,
    records: [Record; SLOTS],
}

impl<const N: usize, const SLOTS: usize> AuditArena<N, SLOTS> {
    pub const fn new(start: usize) -> Self {
        Self {
            arena: Arena::new(start),
            count: AtomicUsize::new(0),
            records: [const { Record::new() }; SLOTS],
        }
    }

    pub fn base_ptr(&self) -> *mut u8 {
        self.arena.base_ptr()
    }

    pub fn count(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    pub fn record(&self, index: usize) -> Option<Allocation> {
        let record = self.records.get(index)?;
        // 读取方必须观察发布状态，不能将尚未写完的尺寸、对齐和指针拼成记录。
        if !record.ready.load(Ordering::Acquire) {
            return None;
        }
        Some(Allocation {
            pointer: record.pointer.load(Ordering::Relaxed),
            size: record.size.load(Ordering::Relaxed),
            align: record.align.load(Ordering::Relaxed),
        })
    }
}

unsafe impl<const N: usize, const SLOTS: usize> GlobalAlloc for AuditArena<N, SLOTS> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { self.arena.reserve(layout, GUARD_BYTES) };
        if pointer.is_null() {
            return pointer;
        }
        for index in 0..GUARD_BYTES {
            // 安全性：reserve 已将哨兵计入当前调用方独占的底层区间。
            unsafe {
                pointer
                    .add(layout.size() + index)
                    .write_volatile(GUARD_VALUE)
            };
        }
        let index = self.count.fetch_add(1, Ordering::Relaxed);
        if let Some(record) = self.records.get(index) {
            record.pointer.store(pointer, Ordering::Relaxed);
            record.size.store(layout.size(), Ordering::Relaxed);
            record.align.store(layout.align(), Ordering::Relaxed);
            record.ready.store(true, Ordering::Release);
        }
        pointer
    }

    unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
}
