//! 共享的内存对象、字节范围与效果分析。
//!
//! 对象身份只能证明独立对象不重叠；删除写入必须另外证明完整字节覆盖。
//! StackAddr 是同一帧内的字节偏移，不是独立槽号。未知偏移、大小和效果
//! 均保守处理；分析实例只应在指针定义及类型布局不变时复用。

use crate::entity::map::SecondaryMap;
use crate::ir::mem_flags::MemFlags;
use crate::*;
use std::cell::RefCell;

/// 地址来源；同一帧内各 StackAddr 共享 Frame 身份，以字节范围区分。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryObject {
    /// 当前函数栈帧，含 ABI 定义的传入区。
    Frame,
    /// 带 `noalias` 属性的函数实参（按形参序号）；与其它对象及不同序号
    /// 的 noalias 实参不别名。
    NoAliasParam(u16),
    /// 模块内全局对象编号。
    Global(u32),
    /// IR 中独立分配的结果值；不能与任意帧地址直接判定 NoAlias。
    Alloca(Value),
    /// 实参、读出的指针或无法追溯的整数转指针。
    Unknown,
}

/// 对象及相对字节偏移；未知偏移仍保留已知的对象身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MemoryAddress {
    pub object: MemoryObject,
    /// None 表示动态索引、溢出或无法解析，绝不表示偏移零。
    pub offset: Option<i64>,
    /// 与其它地址证明间隔用的**相对根**：同一 SSA 指针值（沿用 GEP/Copy/
    /// Bitcast 链回溯）派生的两个地址共享 root，`rel` 是相对根的常量字节偏移。
    pub root: Option<Value>,
    pub rel: Option<i64>,
}

impl MemoryAddress {
    pub const UNKNOWN: Self = Self {
        object: MemoryObject::Unknown,
        offset: None,
        root: None,
        rel: None,
    };

    fn displaced(self, offset: Option<i64>) -> Self {
        Self {
            object: self.object,
            offset: self.offset.zip(offset).and_then(|(a, b)| a.checked_add(b)),
            root: self.root,
            rel: None,
        }
    }
}

/// 一次访问的半开字节区间；不是对象的分配大小。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MemoryRegion {
    pub address: MemoryAddress,
    /// 固定访问宽度；可伸缩类型和无法证明的布局使用 None。
    pub size: Option<u64>,
}

impl MemoryRegion {
    fn bounds(self) -> Option<(i128, i128)> {
        // 中间值用 i128，避免 i64 偏移加 u64 长度发生截断；零宽度不用于删除证明。
        let start = i128::from(self.address.offset?);
        let size = self.size?;
        (size > 0).then_some((start, start + i128::from(size)))
    }

    /// 证明 self 完整覆盖 earlier；可能别名或相同未知地址都不足以证明。
    pub fn fully_covers(self, earlier: Self) -> bool {
        if self.address.object == MemoryObject::Unknown
            || self.address.object != earlier.address.object
        {
            return false;
        }
        match (self.bounds(), earlier.bounds()) {
            (Some((a, b)), Some((c, d))) => a <= c && d <= b,
            _ => false,
        }
    }

    /// 判断字节是否重叠；MustAlias 仅表示区间一致，不代表访问可消除或可重排。
    pub fn alias(self, other: Self) -> AliasResult {
        // 同一 SSA 指针根上的两个访问：相对偏移 + 固定宽度可证明字节区间
        // 不相交（`store p` 与随后的 `load [p+8]` 等不需要知道绝对地址）。
        if let (Some(root_a), Some(root_b)) = (self.address.root, other.address.root)
            && root_a == root_b
            && let (Some(a), Some(b), Some(sa), Some(sb)) =
                (self.address.rel, other.address.rel, self.size, other.size)
            && sa > 0
            && sb > 0
        {
            let (a, b) = (i128::from(a), i128::from(b));
            let (sa, sb) = (i128::from(sa), i128::from(sb));
            if a + sa <= b || b + sb <= a {
                return AliasResult::NoAlias;
            }
            if a == b && sa == sb {
                return AliasResult::MustAlias;
            }
        }
        use MemoryObject::*;
        match (self.address.object, other.address.object) {
            (Unknown, _) | (_, Unknown) => return AliasResult::MayAlias,
            (NoAliasParam(a), NoAliasParam(b)) if a != b => return AliasResult::NoAlias,
            (NoAliasParam(_), Frame | Global(_) | Alloca(_))
            | (Frame | Global(_) | Alloca(_), NoAliasParam(_)) => return AliasResult::NoAlias,
            (Global(a), Global(b)) if a != b => return AliasResult::NoAlias,
            (Global(_), Frame | Alloca(_)) | (Frame | Alloca(_), Global(_)) => {
                return AliasResult::NoAlias;
            }
            (Alloca(a), Alloca(b)) if a != b => return AliasResult::NoAlias,
            // 帧地址可能指向编译器为 alloca 安排的帧区域。
            (Frame, Alloca(_)) | (Alloca(_), Frame) => return AliasResult::MayAlias,
            _ => {}
        }
        match (self.bounds(), other.bounds()) {
            (Some((a, b)), Some((c, d))) if b <= c || d <= a => AliasResult::NoAlias,
            (Some(a), Some(b)) if a == b => AliasResult::MustAlias,
            _ => AliasResult::MayAlias,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AliasResult {
    /// 已证明字节区间不相交。
    NoAlias,
    /// 无法证明不相交，含部分重叠及未知范围。
    MayAlias,
    /// 同一对象上的相同非空固定区间。
    MustAlias,
}

/// ordered 表示不可跨越的可观察/同步边界，不仅是是否写了目标地址。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryEffects {
    /// 可能读取内存，不表示一定有可解析的地址操作数。
    pub reads: bool,
    /// 可能写入内存；调用等未知访问也返回 true。
    pub writes: bool,
    /// 观察或同步屏障，需使此前缓存的内存事实失效。
    pub ordered: bool,
}

impl MemoryEffects {
    /// 效果与结果值数量无关。所有消费者应先检查效果，再判断表达式是否可优化。
    pub fn of(inst: &Instruction) -> Self {
        let ordered = inst.mem_flags.contains(MemFlags::VOLATILE);
        let (reads, writes, barrier) = match inst.opcode {
            Opcode::Load | Opcode::Fload => (true, false, false),
            Opcode::Store | Opcode::Fstore => (false, true, false),
            Opcode::AtomicLoad => (true, false, true),
            Opcode::AtomicStore => (false, true, true),
            Opcode::AtomicRmw | Opcode::Cmpxchg => (true, true, true),
            Opcode::Fence => (false, false, true),
            Opcode::Call
            | Opcode::CallIndirect
            | Opcode::Invoke
            | Opcode::InlineAsm
            | Opcode::AsmBr => (true, true, true),
            // 未建模副作用不允许被各 pass 默认为纯指令。
            _ if inst.opcode.has_side_effect() => (true, true, true),
            _ => (false, false, false),
        };
        Self {
            reads,
            writes,
            ordered: ordered || barrier,
        }
    }
}

/// 可定位的内存访问与其效果；调用等不可定位效果直接查询 MemoryEffects。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryAccess {
    pub region: MemoryRegion,
    pub effects: MemoryEffects,
}

/// 单函数内的惰性地址分析；修改地址定义、类型布局或切换函数后必须重建。
#[derive(Clone, Copy)]
enum Resolution {
    Addr(MemoryAddress),
    Cycle,
}

#[derive(Default)]
pub struct AliasAnalysis {
    memo: RefCell<SecondaryMap<Value, MemoryAddress>>,
    resolution: RefCell<SecondaryMap<Value, Resolution>>,
}

impl AliasAnalysis {
    pub fn new() -> Self {
        Self::default()
    }

    /// 沿 GEP/Copy/Bitcast/块参数追溯来源；不会把未知地址误当作独立内存对象。
    pub fn address(&self, func: &Function, addr: Value) -> MemoryAddress {
        if let Some(&loc) = self.memo.borrow().get(addr) {
            return loc;
        }
        let mut visiting = Vec::new();
        let mut loc = match self.resolve(func, addr, 0, &mut visiting) {
            Resolution::Addr(loc) => loc,
            Resolution::Cycle => MemoryAddress::UNKNOWN,
        };
        let (root, rel) = self.root_relative(func, addr, 0);
        loc.root = root;
        loc.rel = rel;
        self.memo.borrow_mut().insert(addr, loc);
        loc
    }

    /// 沿 GEP/Copy/Bitcast 链求 `(根指针 SSA 值, 相对根的常量字节偏移)`。
    fn root_relative(
        &self,
        func: &Function,
        addr: Value,
        depth: usize,
    ) -> (Option<Value>, Option<i64>) {
        if depth >= 64 {
            return (Some(addr), None);
        }
        let Some(ValueDef::Inst(i, 0)) = func.dfg.value_def(addr) else {
            return (Some(addr), Some(0));
        };
        let inst = func.dfg.inst_data(*i);
        match inst.opcode {
            Opcode::GetElementPtr | Opcode::Bitcast | Opcode::Copy => {
                let Some(&base) = inst.operands.first() else {
                    return (Some(addr), Some(0));
                };
                let (root, base_rel) = self.root_relative(func, base, depth + 1);
                if inst.opcode == Opcode::GetElementPtr {
                    let rel = base_rel
                        .zip(constant_gep_offset(func, inst))
                        .and_then(|(a, b)| a.checked_add(b));
                    (root, rel)
                } else {
                    (root, base_rel)
                }
            }
            _ => (Some(addr), Some(0)),
        }
    }

    fn resolve(
        &self,
        func: &Function,
        addr: Value,
        depth: usize,
        visiting: &mut Vec<Value>,
    ) -> Resolution {
        if depth >= 64 {
            return Resolution::Addr(MemoryAddress::UNKNOWN);
        }
        if visiting.contains(&addr) {
            return Resolution::Cycle;
        }
        if let Some(&resolved) = self.resolution.borrow().get(addr) {
            return resolved;
        }
        let resolved = self.resolve_uncached(func, addr, depth, visiting);
        if matches!(resolved, Resolution::Addr(_)) {
            self.resolution.borrow_mut().insert(addr, resolved);
        }
        resolved
    }

    fn resolve_uncached(
        &self,
        func: &Function,
        addr: Value,
        depth: usize,
        visiting: &mut Vec<Value>,
    ) -> Resolution {
        let Some(def) = func.dfg.value_def(addr) else {
            return Resolution::Addr(MemoryAddress::UNKNOWN);
        };
        match def {
            ValueDef::Param(block, param_idx) => {
                if *block == func.entry() {
                    let noalias = func
                        .param_attrs
                        .get(*param_idx as usize)
                        .is_some_and(|attr| attr.noalias);
                    return Resolution::Addr(if noalias {
                        MemoryAddress {
                            object: MemoryObject::NoAliasParam(*param_idx),
                            offset: Some(0),
                            root: None,
                            rel: None,
                        }
                    } else {
                        MemoryAddress::UNKNOWN
                    });
                }
                // 块参数：沿入边实参求公共基对象；回到正在解析的参数链的
                // 回边（Cycle）忽略不计——它只是本参数的 GEP/拷贝延伸。
                let preds = func.predecessors();
                let pred_list = match preds.get(*block) {
                    Some(list) if !list.is_empty() => list.clone(),
                    _ => return Resolution::Addr(MemoryAddress::UNKNOWN),
                };
                visiting.push(addr);
                let mut common: Option<MemoryObject> = None;
                let mut valid = true;
                let mut saw_edge = false;
                for pred in pred_list {
                    for args in func.dfg.edge_args_to(pred, *block) {
                        let Some(&arg) = args.get(*param_idx as usize) else {
                            valid = false;
                            continue;
                        };
                        match self.resolve(func, arg, depth + 1, visiting) {
                            Resolution::Cycle => {}
                            Resolution::Addr(loc) => {
                                saw_edge = true;
                                if loc.object == MemoryObject::Unknown {
                                    valid = false;
                                } else {
                                    match common {
                                        None => common = Some(loc.object),
                                        Some(obj) if obj == loc.object => {}
                                        Some(_) => valid = false,
                                    }
                                }
                            }
                        }
                    }
                }
                visiting.pop();
                Resolution::Addr(match (valid, saw_edge, common) {
                    (true, true, Some(object)) => MemoryAddress {
                        object,
                        offset: None,
                        root: None,
                        rel: None,
                    },
                    _ => MemoryAddress::UNKNOWN,
                })
            }
            ValueDef::Inst(i, 0) => {
                let inst = func.dfg.inst_data(*i);
                let loc = match inst.opcode {
                    Opcode::StackAddr => MemoryAddress {
                        object: MemoryObject::Frame,
                        offset: inst.immediates.first().and_then(|im| match im {
                            Immediate::Int(n) => Some(*n),
                            _ => None,
                        }),
                        root: None,
                        rel: None,
                    },
                    Opcode::GlobalAddr => match inst.immediates.first() {
                        Some(Immediate::Global(g)) => MemoryAddress {
                            object: MemoryObject::Global(g.0),
                            offset: Some(0),
                            root: None,
                            rel: None,
                        },
                        _ => MemoryAddress::UNKNOWN,
                    },
                    Opcode::Alloca => MemoryAddress {
                        object: MemoryObject::Alloca(addr),
                        offset: Some(0),
                        root: None,
                        rel: None,
                    },
                    Opcode::GetElementPtr | Opcode::Bitcast | Opcode::Copy => {
                        let Some(&base) = inst.operands.first() else {
                            return Resolution::Addr(MemoryAddress::UNKNOWN);
                        };
                        let base_loc = match self.resolve(func, base, depth + 1, visiting) {
                            Resolution::Addr(loc) => loc,
                            Resolution::Cycle => return Resolution::Cycle,
                        };
                        if inst.opcode == Opcode::GetElementPtr {
                            base_loc.displaced(constant_gep_offset(func, inst))
                        } else {
                            base_loc
                        }
                    }
                    _ => MemoryAddress::UNKNOWN,
                };
                Resolution::Addr(loc)
            }
            _ => Resolution::Addr(MemoryAddress::UNKNOWN),
        }
    }

    /// 用函数的目标类型布局计算访问大小，不使用宿主指针宽度。
    pub fn region(&self, func: &Function, addr: Value, ty: TypeId) -> MemoryRegion {
        MemoryRegion {
            address: self.address(func, addr),
            size: fixed_size(&func.types.borrow(), ty).map(u64::from),
        }
    }

    /// 解析 load/store/RMW 的地址与值类型。None 表示不可定位或损坏的访问，
    /// 不能解释成无内存效果；消费者须结合 MemoryEffects 保守处理。
    pub fn access(&self, func: &Function, inst: &Instruction) -> Option<MemoryAccess> {
        let (addr, value) = match inst.opcode {
            Opcode::Load | Opcode::Fload | Opcode::AtomicLoad => {
                (inst.operands.first()?, inst.results.first()?)
            }
            Opcode::Store | Opcode::Fstore | Opcode::AtomicStore => {
                (inst.operands.get(1)?, inst.operands.first()?)
            }
            Opcode::AtomicRmw | Opcode::Cmpxchg => (inst.operands.first()?, inst.operands.get(1)?),
            _ => return None,
        };
        Some(MemoryAccess {
            region: self.region(func, *addr, func.dfg.value_type(*value)?),
            effects: MemoryEffects::of(inst),
        })
    }
}

/// 布局未知、可伸缩或超过布局层 u32 表示范围时，不使用最小大小证明覆盖。
fn fixed_size(types: &TypeStore, ty: TypeId) -> Option<u32> {
    let layout = types.layout(ty).ok()?;
    layout.fixed.then_some(layout.size)
}

/// 分配步长与访问大小共享同一递归边界；溢出和未知类型不能用于别名证明。
fn fixed_allocation_size(types: &TypeStore, ty: TypeId) -> Option<u32> {
    let layout = types.layout(ty).ok()?;
    layout.fixed.then_some(layout.allocation_size)
}

fn constant_index(func: &Function, value: Value) -> Option<i64> {
    let ValueDef::Inst(i, _) = *func.dfg.value_def(value)? else {
        return None;
    };
    let inst = func.dfg.inst_data(i);
    if inst.opcode != Opcode::Iconst {
        return None;
    }
    match inst.immediates.first()? {
        Immediate::Int(n) => Some(*n),
        Immediate::Uint(n) => i64::try_from(*n).ok(),
        Immediate::Const(c) => func.constants.as_i64(*c),
        _ => None,
    }
}

fn constant_gep_offset(func: &Function, inst: &Instruction) -> Option<i64> {
    // 第一索引跨 indexed_ty 对象，其后索引才下钻字段或数组；负索引按原位宽取补码。
    let mut ty = inst.immediates.iter().find_map(|im| match im {
        Immediate::Type(t) => Some(*t),
        _ => None,
    })?;
    let types = func.types.borrow();
    let base = *inst.operands.first()?;
    let TypeEntry::Pointer { addr_space } = types.get(func.dfg.value_type(base)?) else {
        return None;
    };
    // 区间分析使用线性 i64 坐标，尚不能证明窄地址空间回绕后的不相交。
    // 返回未知偏移，禁止在 8/16/32 位目标上拿宿主偏移消除实际别名的访问。
    if types.data_layout.pointer_size(*addr_space) < 8 {
        return None;
    }
    let mut offset = 0i64;
    for (i, &index) in inst.operands.iter().skip(1).enumerate() {
        let index = constant_index(func, index)?;
        let delta = if i == 0 {
            index.checked_mul(i64::from(fixed_allocation_size(&types, ty)?))?
        } else if matches!(types.get(ty), TypeEntry::Struct { .. }) {
            fixed_size(&types, ty)?;
            let field = u32::try_from(index).ok()?;
            let delta = i64::from(types.field_offset(ty, field)?);
            ty = types.aggregate_elem_type(ty, field)?;
            delta
        } else {
            let array = matches!(types.get(ty), TypeEntry::Array { .. });
            ty = types.element_type(ty)?;
            let stride = if array {
                fixed_allocation_size(&types, ty)?
            } else {
                fixed_size(&types, ty)?
            };
            index.checked_mul(i64::from(stride))?
        };
        offset = offset.checked_add(delta)?;
    }
    Some(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_ranges_distinguish_overlap_from_full_coverage() {
        let region = |offset, size| MemoryRegion {
            address: MemoryAddress {
                object: MemoryObject::Frame,
                offset: Some(offset),
                root: None,
                rel: None,
            },
            size: Some(size),
        };
        assert_eq!(region(0, 8).alias(region(1, 1)), AliasResult::MayAlias);
        assert_eq!(region(0, 8).alias(region(8, 8)), AliasResult::NoAlias);
        assert_eq!(region(-8, 8).alias(region(-8, 8)), AliasResult::MustAlias);
        assert!(region(0, 8).fully_covers(region(1, 1)));
        assert!(!region(1, 1).fully_covers(region(0, 8)));
        assert!(!region(0, 0).fully_covers(region(0, 0)));
        assert!(
            !MemoryRegion {
                size: None,
                ..region(0, 8)
            }
            .fully_covers(region(0, 8))
        );
        assert!(
            !MemoryRegion {
                address: MemoryAddress::UNKNOWN,
                ..region(0, 8)
            }
            .fully_covers(region(0, 8))
        );
    }

    #[test]
    fn gep_paths_use_layout_and_keep_unknown_offsets_conservative() {
        let types = TypeContext::new();
        let record = types
            .borrow_mut()
            .struct_anon(vec![TypeId::I8, TypeId::I64], false);
        let sig = FunctionSignature::new(&[(TypeId::I64, "index")], &[]);
        let mut b = FunctionBuilder::new("ranges", types, sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "index")]);
        b.switch_to_block(entry);
        let base = b.alloca(record, 2);
        let zero = b.constant(0i64);
        let one = b.constant(1i64);
        let minus_one = b.constant(-1i64);
        let field = b.gep(base, &[zero, one], record);
        let next = b.gep(base, &[one], record);
        let previous = b.gep(next, &[minus_one], record);
        let unknown = b.gep(base, &[params[0]], record);
        let frame0 = b.stack_addr(0);
        let frame1 = b.stack_addr(1);
        let huge = b.constant(i64::MAX);
        let overflow = b.gep(base, &[huge], record);
        b.ret(&[]);
        let func = b.finish().unwrap();
        let alias = AliasAnalysis::new();
        assert_eq!(alias.address(&func, field).offset, Some(8));
        assert_eq!(alias.address(&func, next).offset, Some(16));
        assert_eq!(alias.address(&func, previous), alias.address(&func, base));
        assert_eq!(alias.address(&func, unknown).offset, None);
        assert_eq!(alias.address(&func, overflow).offset, None);
        assert_eq!(
            alias
                .region(&func, frame0, TypeId::I64)
                .alias(alias.region(&func, frame1, TypeId::I8)),
            AliasResult::MayAlias
        );
    }

    #[test]
    fn noalias_params_and_block_param_bases_are_distinguished() {
        use crate::ir::function::ParamAttributes;
        let sig = FunctionSignature::new(&[(TypeId::PTR, "a"), (TypeId::PTR, "b")], &[]);
        let mut b = FunctionBuilder::new("noalias", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "a"), (TypeId::PTR, "b")]);
        b.set_param_attrs(vec![
            ParamAttributes {
                noalias: true,
                ..Default::default()
            },
            ParamAttributes {
                noalias: true,
                ..Default::default()
            },
        ]);
        let (header, header_params) = b.create_block_with_tys(&[TypeId::PTR]);
        let header_param = header_params[0];
        let next = b.create_block();
        b.switch_to_block(entry);
        b.jump(header, &[params[0]]);
        b.switch_to_block(header);
        let cond = b.constant(0i32);
        let cond_bool = b.icmp(IntCC::Ne, cond, cond);
        b.branch(cond_bool, next, &[], next, &[]);
        b.switch_to_block(next);
        let zero = b.constant(0i64);
        let stride = b.gep(header_param, &[zero], TypeId::I8);
        b.jump(header, &[stride]);
        let func = b.finish().unwrap();
        let alias = AliasAnalysis::new();
        let first = alias.address(&func, params[0]);
        let second = alias.address(&func, params[1]);
        let carried = alias.address(&func, stride);
        assert_eq!(first.object, MemoryObject::NoAliasParam(0));
        assert_eq!(second.object, MemoryObject::NoAliasParam(1));
        assert_eq!(carried.object, MemoryObject::NoAliasParam(0));
        assert_eq!(
            alias
                .region(&func, params[0], TypeId::I64)
                .alias(alias.region(&func, params[1], TypeId::I64)),
            AliasResult::NoAlias
        );
    }

    #[test]
    fn same_pointer_root_constant_offsets_are_disjoint() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[]);
        let mut b = FunctionBuilder::new("root", TypeContext::new(), sig);
        let (entry, params) = b.create_entry_block();
        b.switch_to_block(entry);
        let eight = b.const_int(8i64, TypeId::I64);
        let p8 = b.gep(params[0], &[eight], TypeId::I8);
        b.ret(&[]);
        let func = b.finish().unwrap();
        let alias = AliasAnalysis::new();
        let base = alias.region(&func, params[0], TypeId::I64);
        let next = alias.region(&func, p8, TypeId::I64);
        assert_eq!(base.alias(next), AliasResult::NoAlias);
        assert_eq!(next.alias(next), AliasResult::MustAlias);
    }

    #[test]
    fn scalable_and_overflowing_layouts_have_no_fixed_access_size() {
        let types = TypeContext::new();
        let scalable = types.borrow_mut().scalable_vector_ty(TypeId::I32, 4);
        let huge = types.array_ty(TypeId::I64, u64::MAX);
        assert_eq!(fixed_size(&types.borrow(), scalable), None);
        assert_eq!(fixed_size(&types.borrow(), huge), None);
    }
}
