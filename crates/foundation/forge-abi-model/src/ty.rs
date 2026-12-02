//! 目标无关的**类型视图**：引擎只需要"多大、怎么对齐、是什么形状"。
//!
//! 刻意不依赖 `forge_ir::TypeStore`：IR 的类型是 interned 句柄，而引擎要对
//! "任意真实编译器给的布局"（rustc 的 `Layout`、C 的 ABI 布局）都能工作——
//! 调用方把类型摊成本结构即可（rustc 前端直接把 `rustc_abi::Layout` 投影过来）。

pub use forge_ir::ir::types::FloatFmt;

/// 元素族；浮点格式不能因总位宽相同而丢失。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Elem {
    /// 保存有效位宽；i1 占一个字节不意味着它是 i8 的 ABI 元素。
    Int {
        bits: u32,
    },
    /// 非算术元素（如向量中的指针）。可整值搬运，但不能当短向量基本类型。
    Other,
    Float {
        format: FloatFmt,
    },
}

/// 类型形状（分类规则的判据面）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TyKind {
    /// 整数 / 布尔 / 字符等标量。
    Int,
    /// 指针 / 引用 / 函数指针。
    Ptr,
    /// 浮点标量的精确格式；内存对象大小与对齐仍由 TyView 单独记录。
    Float { format: FloatFmt },
    /// 向量：元素族 + lane 数（如 `<4 x f32>`）。
    Vector { elem: Elem, lanes: u32 },
    /// 聚合字段携带相对对象起始位置的字节偏移；填充与 packed 布局不能由类型重猜。
    Aggregate { fields: Vec<TyField> },
    /// 其它（未建模的标量类型，如定点）：按字节大小当整数处理，但规则可单独识别。
    Other,
}

/// 聚合字段的对象布局。嵌套字段偏移相对于直接父对象，不能当作连续寄存器段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TyField {
    pub offset: u32,
    pub ty: TyView,
}

impl TyField {
    pub fn new(offset: u32, ty: TyView) -> Self {
        Self { offset, ty }
    }
}

/// 一个类型的 ABI 视图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TyView {
    /// 字节大小。
    pub size: u32,
    /// 字节对齐（ABI 要求的自然/声明对齐）。
    pub align: u32,
    /// 分配寄存器前的自然对齐。聚合自身的过对齐不提高此值，成员类型对齐会影响它。
    /// 内存对象仍使用 align；不能拿参数上的额外 align 属性改变寄存器编号。
    pub natural_align: u32,
    pub kind: TyKind,
}

/// 借用 → 拥有（`CallRequest::args/rets` 因此既能收 `Vec`/数组，也能收 `&Vec`/`iter()`）。
impl From<&TyView> for TyView {
    fn from(t: &TyView) -> Self {
        t.clone()
    }
}

impl TyView {
    pub fn new(size: u32, align: u32, kind: TyKind) -> Self {
        Self {
            size,
            align,
            natural_align: align,
            kind,
        }
    }

    pub fn int(size: u32, align: u32) -> Self {
        Self::new(size, align, TyKind::Int)
    }

    pub fn ptr(size: u32) -> Self {
        Self::new(size, size, TyKind::Ptr)
    }

    /// format 决定值语义，size 包含对象尾填充，align 来自目标布局；三者不互相推导。
    pub fn float(format: FloatFmt, size: u32, align: u32) -> Self {
        Self::new(size, align, TyKind::Float { format })
    }

    pub fn vector(elem: Elem, lanes: u32, elem_bytes: u32) -> Self {
        let size = lanes * elem_bytes;
        Self::new(size, size.max(elem_bytes), TyKind::Vector { elem, lanes })
    }

    /// 构造自然布局的合成聚合。真实语言布局应使用 `aggregate` 传入权威偏移。
    pub fn agg(align: u32, members: Vec<TyView>) -> Self {
        let mut size = 0u32;
        let mut alignment = align.max(1);
        let fields = members
            .into_iter()
            .map(|ty| {
                alignment = alignment.max(ty.align.max(1));
                size = size
                    .checked_next_multiple_of(ty.align.max(1))
                    .expect("synthetic aggregate alignment overflow");
                let field = TyField::new(size, ty);
                size = size
                    .checked_add(field.ty.size)
                    .expect("synthetic aggregate size overflow");
                field
            })
            .collect();
        Self::aggregate(
            size.checked_next_multiple_of(alignment)
                .expect("synthetic aggregate tail padding overflow"),
            alignment,
            fields,
        )
    }

    /// 显式对象布局；size 包括尾填充，空字段表可表示尚未展开的非零尺寸对象。
    pub fn aggregate(size: u32, align: u32, fields: Vec<TyField>) -> Self {
        // packed 布局可以降低自然对齐；聚合自身加大的 align 不会提高成员对齐。
        // 不透明对象无法从字段推导，默认采用已知 align；前端若有过对齐信息须显式提供。
        let natural_align = fields
            .iter()
            .map(|f| f.ty.align)
            .max()
            .unwrap_or(align)
            .min(align);
        Self {
            size,
            align,
            natural_align,
            kind: TyKind::Aggregate { fields },
        }
    }

    /// 依对象顺序取得标量叶字段，保留嵌套偏移并验证范围和非重叠。
    /// 未展开的非零对象没有可猜测的字段表，返回 None。
    pub fn scalar_fields(&self) -> Option<Vec<TyField>> {
        fn visit(ty: &TyView, base: u32, out: &mut Vec<TyField>) -> Option<()> {
            let TyKind::Aggregate { fields } = &ty.kind else {
                if ty.size != 0 {
                    out.push(TyField::new(base, ty.clone()));
                }
                return Some(());
            };
            if fields.is_empty() {
                return (ty.size == 0).then_some(());
            }
            let mut sorted: Vec<_> = fields.iter().collect();
            sorted.sort_by_key(|field| field.offset);
            let mut end = 0;
            for field in sorted {
                let next = field.offset.checked_add(field.ty.size)?;
                if (field.ty.size != 0 && field.offset < end) || next > ty.size {
                    return None;
                }
                visit(&field.ty, base.checked_add(field.offset)?, out)?;
                // ZST 可以共享合法字段地址，但不能把非零字段的范围检查游标后移。
                if field.ty.size != 0 {
                    end = next;
                }
            }
            Some(())
        }
        let mut result = Vec::new();
        visit(self, 0, &mut result)?;
        Some(result)
    }

    /// 是否整数族（含指针与其它标量——多数约定把它们走同一个池）。
    pub fn is_int_like(&self) -> bool {
        matches!(self.kind, TyKind::Int | TyKind::Ptr | TyKind::Other)
    }

    pub fn is_float(&self) -> bool {
        matches!(self.kind, TyKind::Float { .. })
    }

    pub fn is_vector(&self) -> bool {
        matches!(self.kind, TyKind::Vector { .. })
    }

    pub fn is_aggregate(&self) -> bool {
        matches!(self.kind, TyKind::Aggregate { .. })
    }

    /// **HFA（同质浮点聚合）**判定：全部成员都是**浮点**标量、且个数在 `max` 之内，
    /// 返回成员数。
    ///
    /// 判据与"为什么只看浮点"：
    ///
    /// - 成员必须具有相同格式和对象大小；同宽的 f16/bf16 也不是 HFA；
    /// - **整数聚合不是 HFA**（那属于 "fit in N×XLEN 整数槽"，由 `aggregate size_le`
    ///   规则命中）。把 `{i64,i64}` 当 HFA 会让 RISC-V/AAPCS64 把它送进浮点池——
    ///   这就是"少写一条 `kind` 谓词、错值静默流到寄存器里"的典型；
    /// - 嵌套聚合按权威偏移递归展开，零尺寸字段不占浮点槽；向量不是 HFA；
    /// - 字段必须紧密排列且没有尾部填充。只有字段类型相同还不足以判定 HFA：
    ///   例如三个 f32 被声明为 16 字节对象时，AAPCS64 使用整数聚合分类。
    pub fn homogeneous_float_agg(&self, max: u32) -> Option<u32> {
        let count = self.homogeneous_float_members(max)?;
        let fields = self.scalar_fields()?;
        let size = fields[0].ty.size;
        (size.checked_mul(count) == Some(self.size)
            && fields
                .iter()
                .enumerate()
                .all(|(i, f)| f.offset == i as u32 * size))
        .then_some(count)
    }

    /// 宽度单位为目标字节。空集合明确关闭 HVA；非空条目必须唯一且能换算位宽。
    pub fn valid_vector_widths(widths: &[u32]) -> bool {
        widths
            .iter()
            .enumerate()
            .all(|(i, &n)| n != 0 && n.checked_mul(8).is_some() && !widths[..i].contains(&n))
    }

    /// 调用方与取参端均复用 HFA/HVA 的对象偏移和类型谓词，不按对象总长反推成员。
    pub fn homogeneous_abi_members(&self, max: u32, vector_bytes: &[u32]) -> Option<u32> {
        self.homogeneous_float_agg(max)
            .or_else(|| self.homogeneous_vector_agg(max, vector_bytes))
    }

    /// 无填充的同宽短向量聚合。成员允许不同基本类型及 lane 数；同质性比较的是
    /// 目标向量对象宽度。调用约定提供允许的字节数，不能由宿主指针或寄存器宽度推测。
    pub fn homogeneous_vector_agg(&self, max: u32, member_bytes: &[u32]) -> Option<u32> {
        if !self.is_aggregate() {
            return None;
        }
        let fields = self.scalar_fields()?;
        let width = fields.first()?.ty.size;
        let count = u32::try_from(fields.len()).ok()?;
        if width == 0
            || !member_bytes.contains(&width)
            || count > max
            || width.checked_mul(count)? != self.size
        {
            return None;
        }
        let bits = width.checked_mul(8)?;
        for (index, field) in fields.iter().enumerate() {
            if field.offset != u32::try_from(index).ok()?.checked_mul(width)?
                || field.ty.size != width
            {
                return None;
            }
            let TyKind::Vector { elem, lanes } = field.ty.kind else {
                return None;
            };
            let lane_bits = match elem {
                Elem::Int { bits } => bits,
                Elem::Float { format } => u32::from(format.checked_total_bits()?),
                Elem::Other => return None,
            };
            // 存储大小相同并不一定是紧密的算术向量，例如按字节存储的布尔 lane。
            if !lane_bits.is_multiple_of(8) || lanes.checked_mul(lane_bits)? != bits {
                return None;
            }
        }
        Some(count)
    }

    /// 同格式、同大小的浮点叶字段，不限制内部/尾部填充。RISC-V 硬浮点聚合的字段展开
    /// 使用此条件；它不同于 AAPCS64 的 HFA 对象布局约束。
    pub fn homogeneous_float_members(&self, max: u32) -> Option<u32> {
        let TyKind::Aggregate { .. } = &self.kind else {
            return None;
        };
        let fields = self.scalar_fields()?;
        if fields.is_empty() || fields.len() as u32 > max {
            return None;
        }
        let first = &fields[0].ty;
        if !first.is_float() {
            return None;
        }
        let count = u32::try_from(fields.len()).ok()?;
        let ok = fields
            .iter()
            .all(|f| f.ty.kind == first.kind && f.ty.size == first.size);
        ok.then_some(count)
    }
}
