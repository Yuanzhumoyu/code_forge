//! 帧内字节范围的统一算术；所有游标先验证再发布，不能以饱和值继续生成地址。
use forge_ir::IrError;
use forge_isa_runtime::machine::stack::StackBase;

pub(crate) fn invalid(what: impl std::fmt::Display) -> IrError {
    IrError::Semantic(format!("invalid stack frame: {what}"))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameBounds {
    pub limit: u32,
}

impl FrameBounds {
    /// 尚未接入目标布局的子区域先遵守公共帧坐标，整帧阶段必须再次应用目标上限。
    pub const fn representation() -> Self {
        Self {
            limit: i32::MAX as u32,
        }
    }
    /// 目标地址范围与下游 i32 帧偏移共同约束；不能从宿主 usize 推断。
    pub fn new(pointer_bytes: u32) -> Result<Self, IrError> {
        if pointer_bytes == 0 {
            return Err(invalid("zero-width target pointer"));
        }
        Ok(Self {
            limit: if pointer_bytes < 4 {
                (1u32 << (pointer_bytes * 8)) - 1
            } else {
                i32::MAX as u32
            },
        })
    }
    pub fn value(self, n: u64) -> Result<u32, IrError> {
        u32::try_from(n)
            .ok()
            .filter(|n| *n <= self.limit)
            .ok_or_else(|| {
                invalid(format!(
                    "{n} bytes exceeds target/frame limit {}",
                    self.limit
                ))
            })
    }
    pub fn add(self, a: u32, b: u32) -> Result<u32, IrError> {
        self.value(u64::from(a) + u64::from(b))
    }
    pub fn align(self, n: u32, align: u32) -> Result<u32, IrError> {
        if align == 0 || align > self.limit {
            return Err(invalid("alignment outside target range"));
        }
        self.value(u64::from(n).next_multiple_of(u64::from(align)))
    }
    pub fn offset(self, n: i64) -> Result<i64, IrError> {
        self.value(n.unsigned_abs())?;
        Ok(n)
    }
    /// 最终 SP 后先放 outgoing 参数，再对齐 spill 区起点。更强对齐需要后端动态
    /// 调整栈基址；仅把 frame_size 四舍五入不能凭空加强调用入口的对齐保证。
    pub fn spill_base(
        self,
        outgoing: u32,
        stack_align: u32,
        spill_align: u32,
    ) -> Result<u32, IrError> {
        if spill_align == 0 || stack_align == 0 || !stack_align.is_multiple_of(spill_align) {
            return Err(invalid(
                "spill alignment requires a stronger stack-base guarantee",
            ));
        }
        self.align(outgoing, spill_align)
    }
    /// 向低地址分配，返回相对局部区的深度；最终地址为 FP - shift - depth。
    /// 对齐的是对象最低地址，不能先对齐旧游标再减去任意大小。
    /// base 是实际 FP 同余类；只对 depth+shift 取整会把非零余数复制到对象地址。
    pub fn object(
        self,
        depth: u32,
        size: u32,
        align: u32,
        shift: u32,
        base: StackBase,
    ) -> Result<u32, IrError> {
        let end = self.add(self.add(shift, depth)?, size)?;
        Ok(self.value(u64::from(base.aligned_depth(u64::from(end), align)?))? - shift)
    }
}

/// 序言实际预留的相邻区域；外置 push 不属于 sub SP 的字节数，但参与 FP 偏移上限。
pub(crate) struct FrameRegions {
    pub locals: u32,
    pub spills: u32,
    pub outgoing: u32,
    pub local_prefix: u32,
    pub minimum: u32,
    /// sub SP 之前的实际同余类，已扣除调用指令与外置序言保存。
    pub base: StackBase,
    pub external: u32,
}

impl FrameRegions {
    pub fn finish(self, bounds: FrameBounds) -> Result<u32, IrError> {
        let locals = bounds.add(self.locals, self.local_prefix)?;
        let occupied = bounds.add(bounds.add(locals, self.spills)?, self.outgoing)?;
        let frame = bounds.value(u64::from(
            self.base
                .aligned_depth(u64::from(occupied.max(self.minimum)), self.base.alignment())?,
        ))?;
        bounds.add(frame, self.external)?;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_frame_checks_regions_padding_and_external_saves_on_each_pointer_width() {
        for width in [1, 2, 4, 8] {
            let bounds = FrameBounds::new(width).unwrap();
            let region = |locals, spills, consumed, external, align| FrameRegions {
                locals,
                spills,
                outgoing: 0,
                local_prefix: 0,
                minimum: 0,
                base: StackBase::aligned(align).unwrap().subtract(consumed),
                external,
            };
            assert_eq!(
                region(bounds.limit, 0, 0, 0, 1).finish(bounds).unwrap(),
                bounds.limit
            );
            assert!(region(bounds.limit, 1, 0, 0, 1).finish(bounds).is_err());
            assert!(region(bounds.limit, 0, 2, 0, 16).finish(bounds).is_err());
            assert!(region(bounds.limit, 0, 0, 1, 1).finish(bounds).is_err());
            assert!(region(bounds.limit, 0, 0, 0, 16).finish(bounds).is_err());
            assert!(bounds.offset(i64::MIN).is_err());
        }
    }

    #[test]
    fn frame_size_is_the_smallest_occupied_range_satisfying_the_real_stack_residue() {
        for pointer_bytes in [1, 2, 4, 8] {
            for saved in [0, 1, 7, 16, 24] {
                for occupied in [0, 1, 8, 16, 23, 60] {
                    let before = StackBase::aligned(16)
                        .unwrap()
                        .subtract(pointer_bytes)
                        .subtract(saved);
                    let frame = FrameRegions {
                        locals: occupied,
                        spills: 0,
                        outgoing: 0,
                        local_prefix: 0,
                        minimum: 0,
                        base: before,
                        external: saved,
                    }
                    .finish(FrameBounds::new(pointer_bytes).unwrap())
                    .unwrap();
                    assert!(frame >= occupied && frame - occupied < 16);
                    assert_eq!((256 - pointer_bytes - saved - frame) % 16, 0);
                }
            }
        }
    }

    #[test]
    fn spill_base_accounts_for_outgoing_padding_on_narrow_and_wide_targets() {
        for pointer_bytes in [1, 2, 4, 8] {
            let bounds = FrameBounds::new(pointer_bytes).unwrap();
            for (outgoing, stack_align, spill_align) in [(1, 16, 8), (7, 12, 3), (19, 64, 32)] {
                let base = bounds
                    .spill_base(outgoing, stack_align, spill_align)
                    .unwrap();
                assert!(base >= outgoing);
                for stack in [0, stack_align, stack_align * 2] {
                    assert_eq!((stack + base) % spill_align, 0);
                }
                assert!(base - outgoing < spill_align);
            }
            assert!(bounds.spill_base(0, 8, 16).is_err());
            assert!(bounds.spill_base(0, 8, 3).is_err());
            assert!(bounds.spill_base(bounds.limit, 16, 16).is_err());
        }
    }

    #[test]
    fn downward_object_alignment_applies_to_low_address_after_size_and_shift() {
        let bounds = FrameBounds::new(4).unwrap();
        for shift in [0, 4, 8, 24, 160] {
            for depth in [0, 1, 7, 13, 24] {
                for size in [1, 3, 8, 17, 176] {
                    for align in [1, 2, 4, 16, 32] {
                        let end = bounds
                            .object(depth, size, align, shift, StackBase::aligned(32).unwrap())
                            .unwrap();
                        assert_eq!((shift + end) % align, 0);
                        assert!(end - size >= depth, "objects overlap");
                    }
                }
            }
        }
    }
}
