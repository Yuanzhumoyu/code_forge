//! 原子内存契约。大小来自值类型，地址宽度来自目标布局，两者互不替代。
//! 即使 relaxed 也要求单次原子访问；目标缺少实现时必须拒绝，不能拆字或降为普通访存。
use crate::{Immediate, Instruction, Opcode, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
/// 同步参与者的范围；与内存序正交。未建模的设备/GPU 范围必须明确拒绝。
pub enum SynchronizationScope {
    /// 同一进程中可能访问该对象的线程。
    #[default]
    CrossThread = 0,
    /// 当前线程及其信号处理程序；仍约束优化器重排。
    SingleThread = 1,
}

impl SynchronizationScope {
    pub fn from_code(code: u64) -> Option<Self> {
        match code {
            0 => Some(Self::CrossThread),
            1 => Some(Self::SingleThread),
            _ => None,
        }
    }
}

/// 原子 load/store 的访问属性；align 是调用者保证的字节对齐。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtomicAccess {
    pub ordering: Ordering,
    pub scope: SynchronizationScope,
    pub align: u32,
    pub volatile: bool,
}

impl AtomicAccess {
    pub fn new(ordering: Ordering, align: u32) -> Self {
        Self {
            ordering,
            scope: SynchronizationScope::CrossThread,
            align,
            volatile: false,
        }
    }
}

/// 解码后的公共视图；立即数的槽位只在本模块定义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtomicInfo {
    /// RMW 的运算类别；其它原子指令为 None。禁止未知编码退化为另一运算。
    pub operation: Option<crate::AtomicRmwOp>,
    pub ordering: Ordering,
    pub failure: Option<Ordering>,
    pub weak: bool,
    pub scope: SynchronizationScope,
    /// Fence 不访问对象，其余操作必须声明非零幂二对齐。
    pub align: Option<u32>,
}

impl AtomicInfo {
    /// 两条路径都能读取；失败 acquire 不能因成功只 release 而丢失。
    pub fn requires_acquire(self) -> bool {
        self.ordering.is_acquire() || self.failure.is_some_and(Ordering::is_acquire)
    }

    /// 目标合并两条路径为一条序列时，任一路径 seq_cst 允许保守加强成功写入。
    /// 普通失败 acquire 不产生 release；失败路径本身仍不能写入对象。
    pub fn requires_release(self) -> bool {
        self.ordering.is_release() || self.requires_seq_cst()
    }

    pub fn requires_seq_cst(self) -> bool {
        self.ordering == Ordering::SequentiallyConsistent
            || self.failure == Some(Ordering::SequentiallyConsistent)
    }
}

impl Instruction {
    pub fn atomic_info(&self) -> Result<Option<AtomicInfo>, &'static str> {
        use Opcode::*;
        let (order_slot, scope_slot, align_slot, count) = match self.opcode {
            AtomicLoad | AtomicStore => (0, 1, Some(2), 3),
            AtomicRmw => (1, 2, Some(3), 4),
            Cmpxchg => (0, 3, Some(4), 5),
            Fence => (0, 1, None, 2),
            _ => return Ok(None),
        };
        if self.immediates.len() != count {
            return Err("atomic instruction has missing or extra immediates");
        }
        let code = |slot| match self.immediates.get(slot) {
            Some(Immediate::Uint(n)) => Ok(*n),
            _ => Err("atomic immediate must be an unsigned code"),
        };
        let ordering = Ordering::from_code(code(order_slot)?).ok_or("unknown atomic ordering")?;
        let scope = SynchronizationScope::from_code(code(scope_slot)?)
            .ok_or("unknown synchronization scope")?;
        let align = align_slot
            .map(|slot| {
                let align =
                    u32::try_from(code(slot)?).map_err(|_| "atomic alignment exceeds u32")?;
                if !align.is_power_of_two() {
                    return Err("atomic alignment must be a nonzero power of two");
                }
                Ok(align)
            })
            .transpose()?;
        use Ordering::*;
        let valid = match self.opcode {
            AtomicLoad => matches!(
                ordering,
                Unordered | Monotonic | Acquire | SequentiallyConsistent
            ),
            AtomicStore => matches!(
                ordering,
                Unordered | Monotonic | Release | SequentiallyConsistent
            ),
            Fence => matches!(
                ordering,
                Acquire | Release | AcquireRelease | SequentiallyConsistent
            ),
            _ => matches!(
                ordering,
                Monotonic | Acquire | Release | AcquireRelease | SequentiallyConsistent
            ),
        };
        if !valid {
            return Err("invalid ordering for atomic operation");
        }
        let (failure, weak) = if self.opcode == Cmpxchg {
            // 失败路径是读取，不能带 release。成功与失败分别编码，不能按枚举数值
            // 比较强弱；合法调用可以要求失败 acquire 而成功仅 release。
            let failure =
                Ordering::from_code(code(1)?).ok_or("unknown cmpxchg failure ordering")?;
            if !matches!(failure, Monotonic | Acquire | SequentiallyConsistent) {
                return Err("cmpxchg failure ordering must be monotonic, acquire or seq_cst");
            }
            let weak = match code(2)? {
                0 => false,
                1 => true,
                _ => return Err("cmpxchg weak must be zero or one"),
            };
            (Some(failure), weak)
        } else {
            (None, false)
        };
        let operation = if self.opcode == AtomicRmw {
            Some(crate::AtomicRmwOp::from_code(code(0)?).ok_or("unknown atomic RMW operation")?)
        } else {
            None
        };
        Ok(Some(AtomicInfo {
            operation,
            ordering,
            failure,
            weak,
            scope,
            align,
        }))
    }

    /// 文本解析及目标专用构建只经此入口改变范围，避免复制各 opcode 的立即数槽位。
    pub fn set_atomic_scope(&mut self, scope: SynchronizationScope) {
        let slot = match self.opcode {
            Opcode::AtomicLoad | Opcode::AtomicStore | Opcode::Fence => 1,
            Opcode::AtomicRmw => 2,
            Opcode::Cmpxchg => 3,
            _ => panic!("scope on non-atomic instruction"),
        };
        self.immediates[slot] = Immediate::Uint(scope as u64);
    }

    pub fn set_atomic_align(&mut self, align: u32) {
        let slot = match self.opcode {
            Opcode::AtomicLoad | Opcode::AtomicStore => 2,
            Opcode::AtomicRmw => 3,
            Opcode::Cmpxchg => 4,
            _ => panic!("alignment on instruction without atomic memory access"),
        };
        self.immediates[slot] = Immediate::Uint(u64::from(align));
    }
}
