//! 内存到 SSA：先做按字节范围约束的块内转发，再提升未逃逸的独立 alloca。
//!
//! StackAddr 是帧内地址，不能当作独占对象删除。完整提升接受入口块中的
//! 独立分配，要求所有使用都是同类型、同端序、无序的直接访问：单元素 alloca
//! 的类型取自自身；逐字节缓冲（`alloca i8, count N`，rustc 降级的指针/返回槽）
//! 的类型由访问推断——全部访问同一类型、大小恰为 N，且有效对齐不小于访问宽度。
//! 跨块使用活跃性和确定初始化数据流构造块参数，循环回边也显式传递值。

use crate::{OptimizationPass, PassResult};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

/// 将精确匹配的读取转发为 SSA 值，并消除已证明独占且确定初始化的分配。
#[derive(Default)]
pub struct Mem2RegPass;

impl Mem2RegPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for Mem2RegPass {
    fn name(&self) -> &'static str {
        "mem2reg"
    }
    fn description(&self) -> &'static str {
        "Forward matching memory accesses and promote owned allocations to SSA"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        promote_to_ssa(func)
    }
}

/// 要求输入满足 IR 的类型、支配及 use-list 不变量。
///
/// 转发保留内存写入，因而适用于帧地址及可被外部观察的对象。完整提升另行证明所有权；
/// 未初始化路径和无法证明的访问保留在内存中，不创建 undef 或改变函数参数。
pub fn promote_to_ssa(func: &mut Function) -> Result<PassResult, IrError> {
    if func.dfg.block_count() == 0 {
        return Ok(PassResult::default());
    }
    let reachable = reachable_blocks(func);
    let mut result = forward_local_loads(func);
    // 逐轮处理入口分配：先做所有权提升（会把参数临时槽里的地址拷贝消掉，
    // 解除对闭包环境分配的所有权阻断），再对仍含常量偏移字段的逐字节缓冲
    // 做字段拆分；拆分出的新分配在下一轮被提升。每轮至少推进一次，终止。
    loop {
        let candidates: Vec<Inst> = func
            .dfg
            .block(func.entry())
            .inst_order
            .iter()
            .copied()
            .filter(|id| {
                let inst = func.dfg.inst_data(*id);
                inst.opcode == Opcode::Alloca && !inst.flags.contains(InstFlags::SIDE_EFFECT)
            })
            .collect();
        let mut progress = false;
        for allocation in candidates {
            if let Some(slot) = owned_slot(func, allocation, &reachable) {
                if promote_owned_slot(func, &slot, &reachable, &mut result) {
                    progress = true;
                }
            } else if split_one_byte_alloca(func, allocation, &reachable, &mut result) {
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    Ok(result)
}

/// 拆分后的一个字段访问：记录访问指令、地址操作数下标、值类型与端序。
struct SplitAccess {
    inst: Inst,
    address_operand: usize,
    ty: TypeId,
    endian: MemFlags,
}

/// 把入口块中的逐字节缓冲 `alloca i8, count N` 按**常量偏移字段**拆成多个单元素
/// 分配：闭包环境/状态结构体常被降级成 `alloca i8, count N` 加若干
/// `gep i8, base, const K` 字段访问，而 [`owned_slot`] 只认直接访问，无法提升
/// 这类槽——于是循环里每个状态字段都留在栈上读写。拆分后各字段成为独立
/// alloca，由下一轮的 [`owned_slot`] 正常提升为 SSA。
///
/// 只在**所有**使用都可解析为常量偏移的 load/store（可经 GEP/Copy/Bitcast 链）
/// 时拆分；逃逸、非常量偏移、重叠字段、不可达块使用或有序访问一律原样保留，
/// 不做猜测。
fn split_one_byte_alloca(
    func: &mut Function,
    allocation: Inst,
    reachable: &HashSet<Block>,
    result: &mut PassResult,
) -> bool {
    // 原始帧地址/内联汇编能触达后端帧区域；与 owned_slot 同一保守条件。
    if func.dfg.insts().any(|(_, inst)| {
        matches!(
            inst.opcode,
            Opcode::StackAddr | Opcode::InlineAsm | Opcode::AsmBr
        )
    }) {
        return false;
    }
    let inst = func.dfg.inst_data(allocation);
    let Some(&ptr) = inst.results.first() else {
        return false;
    };
    let Ok(info) = AllocaInfo::decode(&inst.immediates) else {
        return false;
    };
    if info.element != TypeId::I8 || info.count <= 1 || info.address_space != 0 {
        return false;
    }
    let alias = AliasAnalysis::new();
    // 收集从该分配派生的地址值与全部内存访问；任何非地址派生/访问的使用都拒绝。
    let mut derived: Vec<Value> = vec![ptr];
    let mut derived_insts: Vec<Inst> = Vec::new();
    let mut accesses: Vec<SplitAccess> = Vec::new();
    let mut cursor = 0usize;
    while cursor < derived.len() {
        let value = derived[cursor];
        cursor += 1;
        let address = alias.address(func, value);
        if address.object != MemoryObject::Alloca(ptr) || address.offset.is_none() {
            return false;
        }
        for use_ in func.use_lists.uses(value) {
            let user = func.dfg.inst_data(use_.user);
            if !reachable.contains(&user.block) {
                return false;
            }
            match user.opcode {
                Opcode::GetElementPtr | Opcode::Copy | Opcode::Bitcast if use_.operand_idx == 0 => {
                    let Some(&next) = user.results.first() else {
                        return false;
                    };
                    if !derived.contains(&next) {
                        derived.push(next);
                        derived_insts.push(use_.user);
                    }
                }
                Opcode::Load | Opcode::Fload if use_.operand_idx == 0 => {
                    let Some(&res) = user.results.first() else {
                        return false;
                    };
                    let Some(ty) = func.dfg.value_type(res) else {
                        return false;
                    };
                    accesses.push(SplitAccess {
                        inst: use_.user,
                        address_operand: 0,
                        ty,
                        endian: endian(user.mem_flags),
                    });
                }
                Opcode::Store | Opcode::Fstore if use_.operand_idx == 1 => {
                    let Some(&stored) = user.operands.first() else {
                        return false;
                    };
                    let Some(ty) = func.dfg.value_type(stored) else {
                        return false;
                    };
                    accesses.push(SplitAccess {
                        inst: use_.user,
                        address_operand: 1,
                        ty,
                        endian: endian(user.mem_flags),
                    });
                }
                _ => return false,
            }
        }
    }
    // 没有 GEP/Copy/Bitcast 派生（纯直接访问）留给 owned_slot 原有路径。
    if accesses.is_empty() || derived_insts.is_empty() {
        return false;
    }
    // 按 (偏移, 类型, 端序) 分组；同组访问大小一致，且各组字节区间不得重叠。
    struct Group {
        offset: i64,
        size: u64,
        ty: TypeId,
        endian: MemFlags,
        members: Vec<(Inst, usize)>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for access in &accesses {
        let addr_value = func.dfg.inst_data(access.inst).operands[access.address_operand];
        let address = alias.address(func, addr_value);
        if address.object != MemoryObject::Alloca(ptr) {
            return false;
        }
        let Some(offset) = address.offset else {
            return false;
        };
        let (size, align) = {
            let types = func.types.borrow();
            let Ok(layout) = types.layout(access.ty) else {
                return false;
            };
            if !layout.fixed || layout.size == 0 {
                return false;
            }
            (u64::from(layout.size), u64::from(layout.align.max(1)))
        };
        if offset < 0 {
            return false;
        }
        let offset_u64 = offset as u64;
        let Some(end) = offset_u64.checked_add(size) else {
            return false;
        };
        if end > info.count {
            return false;
        }
        // 原始访问按自然对齐布局；偏移不满足类型对齐则不拆（packed 视图保持原样）。
        if !offset_u64.is_multiple_of(align) {
            return false;
        }
        if let Some(group) = groups.iter_mut().find(|g| {
            g.offset == offset && g.size == size && g.ty == access.ty && g.endian == access.endian
        }) {
            group.members.push((access.inst, access.address_operand));
        } else {
            groups.push(Group {
                offset,
                size,
                ty: access.ty,
                endian: access.endian,
                members: vec![(access.inst, access.address_operand)],
            });
        }
    }
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_unstable_by_key(|&i| groups[i].offset);
    for pair in order.windows(2) {
        let (a, b) = (&groups[pair[0]], &groups[pair[1]]);
        if a.offset as u64 + a.size > b.offset as u64 {
            return false;
        }
    }
    // 先建全部新分配（入口块，支配所有使用点），再改写访问地址。
    let entry = func.entry();
    let mut new_values: Vec<Value> = Vec::with_capacity(groups.len());
    for group in &groups {
        let immediates = AllocaInfo {
            element: group.ty,
            count: 1,
            align: 0,
            address_space: 0,
        }
        .immediates();
        let new_inst = func.make_inst(
            Opcode::Alloca,
            entry,
            SmallVec::new(),
            SmallVec::from_slice(&immediates),
            &[TypeId::PTR],
            InstFlags::NONE,
        );
        let Some(&value) = func.dfg.inst_data(new_inst).results.first() else {
            return false;
        };
        new_values.push(value);
        result.instructions_added += 1;
    }
    // 新分配插在入口块最前：入口块里可能已有被改写的访问，定义必须排在用前
    // （InstOrderViolation 守卫）。
    func.dfg.move_insts_to(entry, 0, new_values.len());
    for (group, &new_ptr) in groups.iter().zip(new_values.iter()) {
        for &(inst, operand) in &group.members {
            func.dfg.inst_mut(inst).operands[operand] = new_ptr;
            func.refresh_inst_uses(inst);
        }
    }
    // 由叶到根删除派生指令，再删原分配。
    for derived_inst in derived_insts.iter().rev() {
        func.kill_inst(*derived_inst);
        result.instructions_removed += 1;
    }
    func.kill_inst(allocation);
    result.instructions_removed += 1;
    result.changed = true;
    true
}

/// 同类型和相同端序的完整 store→load 才可转发；MayAlias 不是值相等的证明。
fn forward_local_loads(func: &mut Function) -> PassResult {
    let alias = AliasAnalysis::new();
    let mut replacements = Vec::new();
    // 字节级常量覆盖：(对象, 字节偏移) → 已知字节。
    let mut byte_folds: Vec<(Block, usize, Inst, Value, TypeId, i128, u32)> = Vec::new();
    for (block_id, block) in func.dfg.blocks() {
        let mut stores: Vec<(MemoryRegion, TypeId, MemFlags, Value)> = Vec::new();
        let mut bytes: HashMap<(MemoryObject, i64), u8> = HashMap::new();
        for (pos, &id) in block.inst_order.iter().enumerate() {
            let inst = func.dfg.inst_data(id);
            let effects = MemoryEffects::of(inst);
            if effects.ordered {
                stores.clear();
                bytes.clear();
                continue;
            }
            if !effects.reads && !effects.writes {
                continue;
            }
            let Some(access) = alias.access(func, inst) else {
                stores.clear();
                bytes.clear();
                continue;
            };
            if effects.writes {
                stores.retain(|(region, ..)| region.alias(access.region) == AliasResult::NoAlias);
                // 先按写入区间失效已知字节，再（若可判定）记下新的常量字节。
                invalidate_bytes(&mut bytes, access.region);
                if inst.opcode == Opcode::Store
                    && let (Some(offset), Some(size)) =
                        (access.region.address.offset, access.region.size)
                    && access.region.address.object != MemoryObject::Unknown
                    && let Some(store_bytes) = constant_value_bytes(func, inst)
                    && store_bytes.len() as u64 == size
                {
                    for (i, byte) in store_bytes.iter().enumerate() {
                        if let Some(at) = offset.checked_add(i as i64) {
                            bytes.insert((access.region.address.object, at), *byte);
                        }
                    }
                }
                if matches!(inst.opcode, Opcode::Store | Opcode::Fstore) {
                    let value = inst.operands[0];
                    stores.push((
                        access.region,
                        func.dfg.value_data(value).ty,
                        endian(inst.mem_flags),
                        value,
                    ));
                }
            } else if matches!(inst.opcode, Opcode::Load | Opcode::Fload) {
                let value = inst.results[0];
                let ty = func.dfg.value_data(value).ty;
                if let Some((.., stored)) = stores.iter().find(|(region, stored_ty, flags, _)| {
                    region.alias(access.region) == AliasResult::MustAlias
                        && *stored_ty == ty
                        && *flags == endian(inst.mem_flags)
                }) {
                    replacements.push((id, value, *stored));
                } else if inst.opcode == Opcode::Load
                    && func.types.is_int(ty)
                    && let Some((bits, width)) =
                        known_load_bits(func, ty, inst, access.region, &bytes)
                {
                    // 常量稍后创建（扫描期持有 &block，不能可变借用），先记录折叠。
                    byte_folds.push((block_id, pos, id, value, ty, bits, width));
                }
            }
        }
    }
    // 常量必须在 load 之前：同块按位置降序“新建到块尾 → 移到 load 位置”。
    byte_folds.sort_by_key(|fold| (fold.0.index(), fold.1));
    for &(block, pos, load, from, ty, bits, width) in byte_folds.iter().rev() {
        let cid = func.constants.intern_int(bits, width);
        let new_inst = func.make_inst(
            Opcode::Iconst,
            block,
            SmallVec::new(),
            smallvec::smallvec![Immediate::Const(cid)],
            &[ty],
            InstFlags::empty(),
        );
        let to = func.dfg.inst_results(new_inst)[0];
        func.dfg.move_insts_to(block, pos, 1);
        replacements.push((load, from, to));
    }
    let count = replacements.len();
    replace_loads(func, &replacements);
    PassResult {
        instructions_removed: count,
        values_replaced: count,
        changed: count != 0,
        ..PassResult::default()
    }
}

/// 让某次写入区间内的已知字节失效；对象或区间不可判定时整表清空（保守）。
fn invalidate_bytes(bytes: &mut HashMap<(MemoryObject, i64), u8>, region: MemoryRegion) {
    match (region.address.object, region.address.offset, region.size) {
        (MemoryObject::Unknown, ..) | (_, None, _) | (_, _, None) => bytes.clear(),
        (object, Some(offset), Some(size)) => {
            let end = offset.saturating_add(size as i64);
            bytes.retain(|(other, at), _| !(*other == object && *at >= offset && *at < end));
        }
    }
}

/// 标量常量 store 的内存字节（按端序、宽度取值的类型大小）；非 Iconst 返回 None。
fn constant_value_bytes(func: &Function, inst: &Instruction) -> Option<Vec<u8>> {
    let value = *inst.operands.first()?;
    let ty = func.dfg.value_type(value)?;
    if !func.types.is_int(ty) {
        return None;
    }
    let size = usize::try_from(func.types.size_bytes(ty)).ok()?;
    if size == 0 || size > 8 {
        return None;
    }
    let ValueDef::Inst(iconst, 0) = *func.dfg.value_def(value)? else {
        return None;
    };
    let iconst = func.dfg.inst_data(iconst);
    if iconst.opcode != Opcode::Iconst {
        return None;
    }
    let cid = iconst.immediates.iter().find_map(|imm| imm.as_const())?;
    let bits = func.constants.as_i64(cid)? as u64;
    Some(if inst.mem_flags.contains(MemFlags::BIG_ENDIAN) {
        bits.to_be_bytes()[8 - size..].to_vec()
    } else {
        bits.to_le_bytes()[..size].to_vec()
    })
}

/// 整数 load 的全部字节都已知时返回 (按端序组合的位值, 位宽)。
fn known_load_bits(
    func: &Function,
    ty: TypeId,
    inst: &Instruction,
    region: MemoryRegion,
    bytes: &HashMap<(MemoryObject, i64), u8>,
) -> Option<(i128, u32)> {
    let size = usize::try_from(func.types.size_bytes(ty)).ok()?;
    if size == 0 || size > 8 {
        return None;
    }
    if !matches!(
        region.address.object,
        MemoryObject::Alloca(_) | MemoryObject::Frame
    ) {
        return None;
    }
    let offset = region.address.offset?;
    if region.size != Some(size as u64) {
        return None;
    }
    let mut raw = [0u8; 8];
    for (i, slot) in raw.iter_mut().take(size).enumerate() {
        *slot = *bytes.get(&(region.address.object, offset + i as i64))?;
    }
    let bits = if inst.mem_flags.contains(MemFlags::BIG_ENDIAN) {
        u64::from_be_bytes(raw) >> (8 * (8 - size))
    } else {
        u64::from_le_bytes(raw)
    };
    Some((bits as i128, (size * 8) as u32))
}

/// 先闭合替换链，再统一 RAUW 和删除。编号不代表控制流顺序：某个 store 的值
/// 可能来自另一个待删 load，边实参也可能使用它。终值必须仍有活跃定义。
fn replace_loads(func: &mut Function, replacements: &[(Inst, Value, Value)]) {
    let mut forwarded: SecondaryMap<Value, Value> = SecondaryMap::new();
    for &(_, from, to) in replacements {
        forwarded.insert(from, to);
    }
    for &(_, from, _) in replacements {
        let mut path = Vec::new();
        let mut to = from;
        while let Some(&next) = forwarded.get(to) {
            path.push(to);
            // 合法 SSA 的依赖链在跨回边时终止于块参数，不会形成纯 load 替换环。
            assert!(
                path.len() <= replacements.len(),
                "cyclic load replacement in invalid SSA"
            );
            to = next;
        }
        for value in path {
            forwarded.insert(value, to);
        }
    }
    // 终结符的操作数不在 use-lists 里：必须走覆盖“指令 + 终结符”的统一替换，
    // 否则 `br` 条件直接使用 load 结果时会留下未定义值（严格校验实测）。
    func.apply_replacements(&forwarded);
    for &(id, _, _) in replacements {
        func.kill_inst(id);
    }
}

fn endian(flags: MemFlags) -> MemFlags {
    flags & (MemFlags::LITTLE_ENDIAN | MemFlags::BIG_ENDIAN)
}

/// 不逃逸且直接按一个类型访问的分配；不能从只出现 Load/Store opcode 推出不逃逸，
/// store 的值操作数若是该指针，就是把地址存到了别处。
struct OwnedSlot {
    allocation: Inst,
    ty: TypeId,
    loads: HashSet<Inst>,
    stores: HashSet<Inst>,
}

fn owned_slot(func: &Function, allocation: Inst, reachable: &HashSet<Block>) -> Option<OwnedSlot> {
    let inst = func.dfg.inst_data(allocation);
    let ptr = *inst.results.first()?;
    let info = AllocaInfo::decode(&inst.immediates).ok()?;
    if info.address_space != 0 {
        return None;
    }
    // 原始帧地址及内联汇编能访问后端安排的帧区域；没有独占性就不删除分配。
    // 普通调用只能经逃逸指针访问此对象，下面的逐操作数检查会拒绝该情况。
    if func.dfg.insts().any(|(_, inst)| {
        matches!(
            inst.opcode,
            Opcode::StackAddr | Opcode::InlineAsm | Opcode::AsmBr
        )
    }) {
        return None;
    }
    let mut loads = HashSet::new();
    let mut stores = HashSet::new();
    let mut access_endian = None;
    // 逐字节缓冲（`alloca i8, count N`）的真实类型由访问决定：所有直接访问
    // 必须是**同一个**类型，下面再校验大小与对齐。单元素 alloca 仍以自身
    // 元素类型为准（旧语义）。
    let mut access_ty: Option<TypeId> = None;
    for use_ in func.use_lists.uses(ptr) {
        let user = func.dfg.inst_data(use_.user);
        if !reachable.contains(&user.block) || MemoryEffects::of(user).ordered {
            return None;
        }
        let value = match (user.opcode, use_.operand_idx) {
            (Opcode::Load | Opcode::Fload, 0) => {
                loads.insert(use_.user);
                *user.results.first()?
            }
            (Opcode::Store | Opcode::Fstore, 1) => {
                stores.insert(use_.user);
                *user.operands.first()?
            }
            _ => return None,
        };
        let value_ty = func.dfg.value_type(value)?;
        match access_ty {
            None => access_ty = Some(value_ty),
            Some(previous) if previous != value_ty => return None,
            Some(_) => {}
        }
        let flags = endian(user.mem_flags);
        if access_endian.is_some_and(|previous| previous != flags) {
            return None;
        }
        access_endian = Some(flags);
    }
    let access_ty = access_ty?;
    let alias = AliasAnalysis::new();
    let ty = if info.count == 1 {
        // 单元素 alloca：类型就是元素类型，访问必须与它一致。
        if access_ty != info.element {
            return None;
        }
        info.element
    } else {
        // 字节计数缓冲：只提升"类型一致且大小恰好等于缓冲"的标量槽。
        // 对齐 = 0 表示按 i8 的自然对齐（1 字节），不能支撑更宽的访问。
        if info.element != TypeId::I8 {
            return None;
        }
        let region = alias.region(func, ptr, access_ty);
        let size = region.size.filter(|size| *size > 0)?;
        if size != info.count {
            return None;
        }
        let align = if info.align == 0 {
            1
        } else {
            u64::from(info.align)
        };
        if align < size {
            return None;
        }
        access_ty
    };
    let region = alias.region(func, ptr, ty);
    if !region.size.is_some_and(|size| size > 0) {
        return None;
    }
    Some(OwnedSlot {
        allocation,
        ty,
        loads,
        stores,
    })
}

fn reachable_blocks(func: &Function) -> HashSet<Block> {
    let mut reachable = HashSet::new();
    let mut work = vec![func.entry()];
    while let Some(block) = work.pop() {
        if reachable.insert(block) {
            work.extend(func.dfg.block_successors(block));
        }
    }
    reachable
}

/// 初始化取所有前驱的交集；活跃性取后继的并集。先完成全部证明再修改 IR，
/// 任一可达路径读到未初始化值时保留原访问，不能用未来写入或任意常量填补。
fn promote_owned_slot(
    func: &mut Function,
    slot: &OwnedSlot,
    reachable: &HashSet<Block>,
    result: &mut PassResult,
) -> bool {
    let n = func.dfg.block_count();
    let entry = func.entry();
    let preds = func.predecessors();
    let mut defines = vec![false; n];
    let mut uses_before_def = vec![false; n];
    let mut last_store = vec![None; n];
    for &block in reachable {
        let i = block.index() as usize;
        for &id in &func.dfg.block(block).inst_order {
            if slot.loads.contains(&id) && !defines[i] {
                uses_before_def[i] = true;
            }
            if slot.stores.contains(&id) {
                defines[i] = true;
                last_store[i] = Some(func.dfg.inst_data(id).operands[0]);
            }
        }
    }
    // 必然初始化是 must 分析：从全集开始递减，入口强制未初始化。循环不能
    // 仅凭回边上的写入把首次迭代也判成已初始化。
    let mut initialized_in = vec![true; n];
    let mut initialized_out = vec![true; n];
    loop {
        let mut changed = false;
        for &block in reachable {
            let i = block.index() as usize;
            let incoming = block != entry
                && preds.get(block).is_some_and(|ps| {
                    ps.iter()
                        .filter(|p| reachable.contains(p))
                        .all(|p| initialized_out[p.index() as usize])
                });
            let outgoing = incoming || defines[i];
            changed |= initialized_in[i] != incoming || initialized_out[i] != outgoing;
            initialized_in[i] = incoming;
            initialized_out[i] = outgoing;
        }
        if !changed {
            break;
        }
    }
    if reachable
        .iter()
        .any(|b| uses_before_def[b.index() as usize] && !initialized_in[b.index() as usize])
    {
        return false;
    }
    let mut live_in = uses_before_def;
    loop {
        let mut changed = false;
        for &block in reachable {
            let i = block.index() as usize;
            if !live_in[i]
                && !defines[i]
                && func
                    .dfg
                    .block_successors(block)
                    .iter()
                    .any(|b| live_in[b.index() as usize])
            {
                live_in[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // 所有活跃入口都建参数（非最小 phi），之后 coalesce 可折叠单前驱参数。
    // 不能给函数入口附加参数，也不能给不可达前驱猜测一个已初始化值。
    for &block in reachable {
        if live_in[block.index() as usize]
            && (block == entry
                || func.dfg.block_param_values(block).len() >= u16::MAX as usize
                || preds
                    .get(block)
                    .is_some_and(|ps| ps.iter().any(|p| !reachable.contains(p))))
        {
            return false;
        }
    }
    let mut parameters: SecondaryMap<Block, Value> = SecondaryMap::new();
    // 按块编号创建，确保参数编号不受 HashSet 遍历顺序影响。
    for (i, &live) in live_in.iter().enumerate() {
        let block = Block::new(i as u32);
        if reachable.contains(&block) && live {
            let index = func.dfg.block_param_values(block).len();
            let value = func
                .dfg
                .make_value(slot.ty, ValueDef::Param(block, index as u16));
            let data = func.dfg.block_mut(block);
            data.params.push(slot.ty);
            data.param_values.push(value);
            parameters.insert(block, value);
        }
    }
    // 参数先建齐，再接回边；中间态不暴露给其它 pass 或校验器。
    for (block, _) in parameters.iter() {
        let mut unique_preds: Vec<Block> =
            preds.get(block).into_iter().flatten().copied().collect();
        // 重建终结符会分配指令编号；稳定顺序也保证输出不受哈希种子影响。
        unique_preds.sort_unstable_by_key(|pred| pred.index());
        unique_preds.dedup();
        for pred in unique_preds {
            let value = last_store[pred.index() as usize]
                .or_else(|| parameters.get(pred).copied())
                .expect("live initialized predecessor has an SSA value");
            append_edge_value(func, pred, block, value);
        }
    }
    let mut replacements = Vec::new();
    for i in 0..n {
        let block = Block::new(i as u32);
        if !reachable.contains(&block) {
            continue;
        }
        let mut current = parameters.get(block).copied();
        let ids = func.dfg.block(block).inst_order.clone();
        for id in ids {
            if slot.stores.contains(&id) {
                current = Some(func.dfg.inst_data(id).operands[0]);
            }
            if slot.loads.contains(&id) {
                let value = func.dfg.inst_data(id).results[0];
                replacements.push((
                    id,
                    value,
                    current.expect("load initialization proven before mutation"),
                ));
            }
        }
    }
    replace_loads(func, &replacements);
    result.values_replaced += replacements.len();
    result.instructions_removed += replacements.len() + slot.stores.len() + 1;
    result.changed = true;
    for id in slot.stores.iter().copied().chain([slot.allocation]) {
        func.kill_inst(id);
    }
    true
}

/// 同一终结符可以有多条边指向同一块，且各边原有实参不同；逐边追加而非整体覆盖。
fn append_edge_value(func: &mut Function, pred: Block, target: Block, value: Value) {
    match func.dfg.term_kind(pred) {
        Some(TermKind::Jump) => {
            let (to, args) = func.dfg.term_jump(pred).unwrap();
            let mut args = args.to_vec();
            args.push(value);
            func.jump(pred, to, &args);
        }
        Some(TermKind::Branch) => {
            let (cond, yes, a, no, b) = func.dfg.term_branch(pred).unwrap();
            let mut a = a.to_vec();
            let mut b = b.to_vec();
            if yes == target {
                a.push(value);
            }
            if no == target {
                b.push(value);
            }
            func.branch(pred, cond, yes, &a, no, &b);
        }
        Some(TermKind::Switch) => {
            let view = func.dfg.term_switch(pred).unwrap();
            let disc = view.discriminant;
            let default = view.default_block;
            let mut args = view.default_args.to_vec();
            if default == target {
                args.push(value);
            }
            let cases: Vec<_> = view
                .cases
                .iter()
                .map(|case| {
                    let mut args = case.args.to_vec();
                    if case.target == target {
                        args.push(value);
                    }
                    (case.value, case.target, args)
                })
                .collect();
            let refs: Vec<_> = cases
                .iter()
                .map(|(key, to, args)| (*key, *to, args.as_slice()))
                .collect();
            func.switch(pred, disc, default, &args, &refs);
        }
        Some(TermKind::Invoke) => {
            let (callee, args, ty, normal, a, unwind, b) = func.dfg.term_invoke(pred).unwrap();
            let args = args.to_vec();
            let mut a = a.to_vec();
            let mut b = b.to_vec();
            if normal == target {
                a.push(value);
            }
            if unwind == target {
                b.push(value);
            }
            func.invoke(pred, callee, &args, ty, normal, &a, unwind, &b);
        }
        _ => unreachable!("predecessor must have an outgoing edge"),
    }
}
