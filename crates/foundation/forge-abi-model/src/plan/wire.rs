//! 完整调用计划的有界字节格式；不依赖 ABI 引擎、ISA 目录或 Rust 内存布局。
//! 显示文本不包含全部物理事实，不能用作可还原的传输格式。字段变更必须升级版本。
//! 当前模型没有递归边；最深容器为固定层数，输入不能构造任意递归深度。
use super::*;
mod codec;
use codec::{Decode, Encode, Wire};
pub use codec::{PlanCodecError, PlanCodecLimits};
mod values;

const MAGIC: &[u8; 8] = b"FGPLAN10";

impl AbiPlan {
    /// 保存编译时实际采用的计划，不传规则后由接收方再次规划。
    /// 限额由外层请求所有者指定，不从进程环境或后端名称选择默认值。
    pub fn encode_wire(&self, limits: PlanCodecLimits) -> Result<Vec<u8>, PlanCodecError> {
        let mut out = Encode::new(limits);
        out.bytes(MAGIC)?;
        self.write(&mut out)?;
        Ok(out.finish())
    }

    /// 精确解码本版本；拒绝未知标签、截断、尾随字节和超预算的分配。
    /// 成功只证明结构可还原，不认证机器码、寄存器目录或 ABI 作者的声明。
    /// 目标布局与函数源类型属于外层产物，必须一并交付并另行核对。
    pub fn decode_wire(bytes: &[u8], limits: PlanCodecLimits) -> Result<Self, PlanCodecError> {
        let mut input = Decode::new(bytes, limits)?;
        if input.take(MAGIC.len())? != MAGIC {
            return Err(PlanCodecError::Version);
        }
        let plan = Self::read(&mut input)?;
        input.finish()?;
        Ok(plan)
    }
}

// 解构不带 `..`：模型新增字段但未进入格式时，编译直接失败，不能静默漏传。
// 构造也直接使用模型，避免维护第二套镜像结构与转换代码。
macro_rules! record {
    ($ty:ident { $($field:ident : $ft:ty),* $(,)? }) => {
        impl Wire for $ty {
            const MIN: usize = 0 $(+ <$ft as Wire>::MIN)*;
            fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
                let Self { $($field),* } = self;
                $($field.write(out)?;)*
                Ok(())
            }
            fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
                Ok(Self { $($field: <$ft as Wire>::read(input)?),* })
            }
        }
    };
}

record!(AbiPlan {
    conv: String, revision: Option<crate::AbiRevision>, variadic: bool,
    position: PositionRule, args: Vec<ArgLoc>, ret: RetLoc,
    ret_parts: Vec<Vec<RegisterPart>>, stack: StackLayout,
    callee_saved: CalleeSavedPlan, hidden: HiddenSlots, clobbers: Vec<Clobber>,
    callee_pop_bytes: u32, va_area: Option<VaArea>, widen_to_bits: Option<u16>, note: Option<String>,
});
record!(RegRef {
    index: u32,
    slot: u32,
    class: forge_ir::RegClass,
    name: String
});
record!(PReg {
    num: u32,
    class: forge_ir::RegClass
});
record!(Clobber {
    reg: PReg,
    start: u16,
    end: u16
});
record!(RegisterPart {
    offset: u32,
    size: u32,
    carrier: Carrier
});
record!(ArgumentCopy {
    part: usize,
    reg: RegRef
});
record!(ArgLoc {
    what: String, index: Option<usize>, size: u32, place: Placement,
    copies: Vec<ArgumentCopy>, parts: Vec<RegisterPart>,
});
record!(StackLayout {
    align: u32, slot_bytes: u32, shadow_bytes: u32, first_arg_offset: i32,
    arg_area_bytes: u32, byval_area_bytes: u32, caller_copy_min_align: u32, red_zone: Option<u32>,
    named_slot_bytes: u32, named_scalar_placement: SlotPlacement,
});
record!(CalleeSavedPlan { regs: Vec<RegRef>, includes_fp: bool, includes_link: bool });
record!(HiddenSlots {
    sret: Option<PointerLoc>, sret_echo: Option<RegRef>, context: Option<RegRef>,
    variadic: Vec<VariadicValue>,
});
record!(VariadicValue { reg: RegRef, carrier: Carrier, bytes: Vec<u8> });
record!(VaStart {
    int_slots: u32,
    float_slots: u32,
    stack_bytes: u32
});
record!(VariadicStackSlot {
    frame: i32,
    bytes: u32,
    unit: u32,
    placement: SlotPlacement
});
record!(VaArea {
    shape: Option<String>, size: u32, align: u32, stack_only: bool, start: VaStart,
    fields: Vec<VaField>, save: Option<VaSaveArea>, save_contiguous: bool, arg_rules: VaArgRules, stack_operands: Vec<VariadicStackSlot>,
});
record!(VaArgRule {
    passing: VaArgPassing, align: VaArgAlign, cursor: usize, base: Option<usize>,
    overflow: Option<usize>, limit: u64, signed_limit: bool, step: u32, overflow_step: u32,
    cursor_origin: u32, cursor_counts_down: bool,
    slot_placement: SlotPlacement, overflow_placement: SlotPlacement,
});
record!(VaArgRules { int: VaArgRule, float: VaArgRule, aggregate: Option<VaAggregateArgRule> });
record!(VaField {
    name: String,
    offset: u32,
    size: u32
});
record!(VaSaveArea { size: u32, align: u32, frame_offset: Option<i32>, slots: Vec<VaSaveSlot> });
record!(VaSaveSlot {
    reg: RegRef,
    offset: u32,
    size: u32
});

macro_rules! tags {
    ($ty:ident { $($variant:ident = $tag:literal),* $(,)? }) => {
        impl Wire for $ty {
            const MIN: usize = 1;
            fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
                let tag: u8 = match self { $(Self::$variant => $tag),* };
                tag.write(out)
            }
            fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
                match u8::read(input)? {
                    $($tag => Ok(Self::$variant),)*
                    _ => Err(PlanCodecError::Tag),
                }
            }
        }
    };
}
tags!(Extension { None = 0, ZeroExt = 1, SignExt = 2 });
tags!(Purpose { Normal = 0, StructReturn = 1, Context = 2, VariadicMeta = 3, ByVal = 4 });
tags!(PositionRule { ByClass = 0, ByPosition = 1 });
