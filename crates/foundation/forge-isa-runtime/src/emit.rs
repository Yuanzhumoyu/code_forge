//! CodeSink — byte-level code buffer with label fixup support.
//!
//! Provides a growable byte buffer for machine code emission.
//! Supports deferred label resolution: branches can reference labels
//! that haven't been bound yet; `finish()` returns bytes and remaining relocations.

use crate::machine::reloc_patcher::RelocPatcher;
use crate::{RelocKind, Relocation, SymbolRef};
use forge_ir::ImmStr;
use forge_ir::{Block, Endianness};
use std::sync::Arc;

/// 机器层 label —— IR 块，或**机器层自造（分配出来）的标签**。
///
/// 存在理由：机器 IR 的 label 复用 IR 的 `Block` 句柄，但统一尾声**不是 IR 块**
/// （它由 `TargetFrameLowering::emit_epilogue` 发射、`return` 块通过
/// `emit_epilogue_jump` 跳到它）。历史实现用过魔数 `Block(0xFFFFFFFD)`、
/// 后来又用"唯一的哨兵常量"——两者都要么可能与真实块索引碰撞、要么把"只能有一个
/// 机器标签"写死。v23 M5：机器标签改为**在 [`CodeSink::new_label`] 里分配**
/// （id 落在高位区间，与 IR 块 id 天然分离），于是"要几个有几个"，也没有哨兵常量。
///
/// 编码侧仍需要一个数字 id（定宽 ISA 把它塞进 label 位域、变长走 reloc，
/// 由 encoder → `use_label_at` → patcher 消费），用 [`LabelRef::id`] 取 /
/// [`LabelRef::from_id`] 还原。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LabelRef {
    /// 真实 IR 块（id = `block.0`）。
    Block(Block),
    /// 机器层分配的标签（id = `MACHINE_LABEL_BASE + n`，见 [`LabelRef::MACHINE_LABEL_BASE`]）。
    Machine(u32),
}

impl LabelRef {
    /// 机器标签 id 区间的基址。IR 块 id 由 `Block::new` 从 0 起给，实际函数的块数
    /// 远小于此（发射侧有 `debug_assert` 兜住"块数 < 基址"）⇒ 两个区间不可能撞上。
    ///
    /// 定宽 ISA 会把 id 写进 label 位域（位宽可能远小于 32），但那个数字**只是查找键**，
    /// 真正的偏移由 fixup 打补丁——所以基址取高位不影响可编码性（既有实现用
    /// `0xFFFF_FFFD` 也是同理）。
    pub const MACHINE_LABEL_BASE: u32 = 0x8000_0000;

    /// 编码 id（塞进指令 label 槽 / 供 fixup 查表）。
    pub fn id(self) -> u32 {
        match self {
            LabelRef::Block(b) => b.index(),
            LabelRef::Machine(n) => Self::MACHINE_LABEL_BASE + n,
        }
    }

    /// 由编码 id 还原：高位区间 → 机器标签；其余 → IR 块。
    ///
    /// 编码器把 label 槽写成数字、`use_label_at` 再从数字还原——**这是唯一
    /// 允许"数字 ↔ 标签"互转的边界**（生成的 machine.rs 调它）。
    pub fn from_id(id: u32) -> LabelRef {
        if id >= Self::MACHINE_LABEL_BASE {
            LabelRef::Machine(id - Self::MACHINE_LABEL_BASE)
        } else {
            LabelRef::Block(Block::new(id))
        }
    }
}

impl From<Block> for LabelRef {
    fn from(block: Block) -> Self {
        LabelRef::Block(block)
    }
}

/// Byte-level code emission buffer with label fixup support.
pub struct CodeSink {
    /// 本次发射允许的目标扩展；与宿主 CPU 无关，追加事务共享同一不可变集合。
    features: Arc<crate::TargetFeatures>,
    address_symbols: Arc<[SymbolRef]>,
    /// 暂存段的函数绝对起点；None 为完整函数，Some 为尚未提交的追加事务。
    origin: Option<usize>,
    cfi: Option<crate::machine::cfi::CfiRecorder>,
    data: Vec<u8>,
    /// Label bindings: Block(label_id) → offset in data.
    labels: std::collections::HashMap<LabelRef, usize>,
    /// Pending label references: (patch_offset, label, reloc_kind).
    pending: Vec<(LabelRef, Relocation)>,
    /// 已选长形式的稳定序号；只增长、不撤销，有限次布局即可收敛。
    label_relaxations: Arc<std::collections::BTreeSet<usize>>,
    next_label_sequence: usize,
    /// 短形式的实际字节区间，重定位失败时用于定位声明的替代序列。
    short_label_sequences: Vec<(usize, std::ops::Range<usize>)>,
    endian: Endianness,
    /// Relocations to be recorded (emitted to output).
    relocs: Vec<Relocation>,
    /// 下一个可分配的**机器标签**序号（v23 M5：机器标签由 sink 分配，不再用哨兵常量）。
    next_machine_label: u32,
    /// Backend-specific relocation encoder (used by `finish` to patch
    /// in-function label fixups; None encodes a contiguous target-endian integer).
    patcher: Option<Arc<dyn RelocPatcher>>,
}

impl CodeSink {
    pub fn new(endian: Endianness) -> Self {
        Self::with_target_features(endian, crate::TargetFeatures::new())
    }

    /// 编译发射显式传入请求能力，直接构造的 sink 默认只允许基线。
    /// 不提供修改入口：帧候选或嵌套事务不能扩大父请求授予的能力。
    pub fn with_target_features(endian: Endianness, features: crate::TargetFeatures) -> Self {
        Self {
            features: Arc::new(features),
            address_symbols: Arc::from([]),
            origin: None,
            cfi: None,
            data: Vec::new(),
            labels: std::collections::HashMap::new(),
            pending: Vec::new(),
            label_relaxations: Arc::new(Default::default()),
            next_label_sequence: 0,
            short_label_sequences: Vec::new(),
            endian,
            relocs: Vec::new(),
            next_machine_label: 0,
            patcher: None,
        }
    }

    /// 只读请求能力，用于直接发射路径的候选选择；事务不能扩大这份集合。
    pub fn target_features(&self) -> &crate::TargetFeatures {
        &self.features
    }

    /// 所有机器指令发射入口共用检查，包括不经过 VCode 的帧与探测指令。
    /// 指令声明来自后端，公共层不解释名称、位宽或扩展的隐含关系。
    pub fn check_instruction<I: crate::machine::inst::MachineInst>(
        &self,
        inst: &I,
    ) -> Result<(), crate::machine::encoder::EncodeError> {
        for feature in inst.required_features() {
            if !self.features.contains(feature) {
                return Err(crate::machine::encoder::EncodeError::Other(format!(
                    "instruction {inst:?} requires target feature `{feature}`"
                )));
            }
        }
        if let Some(sequence) = inst.encoded_sequence() {
            for child in sequence {
                self.check_instruction(child)?;
            }
        }
        Ok(())
    }

    /// 原子追加一段发射结果。闭包成功后提交字节、标签、重定位及 CFI；
    /// 返回错误或展开 panic 时原 sink 不变。后端在这里完成序言／尾声的全部
    /// 编码和状态校验，不能只回滚 bytes 而保留半截 CFI 或探测重定位。
    ///
    /// 暂存 sink 的 offset 是函数绝对位置，bytes 只包含本次追加部分；
    /// 不允许在事务中 finish/take_cfi。允许嵌套事务，内层成功仍由外层统一提交。
    /// 只复制 CFI 当前状态，已有代码、标签表和 CFI 行均不复制。
    pub fn transaction<T, E>(
        &mut self,
        emit: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut staged = Self {
            features: Arc::clone(&self.features),
            address_symbols: Arc::clone(&self.address_symbols),
            origin: Some(self.offset()),
            cfi: self
                .cfi
                .as_ref()
                .map(crate::machine::cfi::CfiRecorder::stage),
            data: Vec::new(),
            labels: Default::default(),
            pending: Vec::new(),
            label_relaxations: Arc::clone(&self.label_relaxations),
            next_label_sequence: self.next_label_sequence,
            short_label_sequences: Vec::new(),
            endian: self.endian,
            relocs: Vec::new(),
            next_machine_label: self.next_machine_label,
            patcher: self.patcher.clone(),
        };
        let value = emit(&mut staged)?;
        self.data.extend(staged.data);
        self.labels.extend(staged.labels);
        self.pending.extend(staged.pending);
        self.next_label_sequence = staged.next_label_sequence;
        self.short_label_sequences
            .extend(staged.short_label_sequences);
        self.relocs.extend(staged.relocs);
        self.next_machine_label = staged.next_machine_label;
        self.patcher = staged.patcher;
        if let Some(cfi) = staged.cfi {
            if let Some(current) = &mut self.cfi {
                current.append(cfi);
            } else {
                self.cfi = Some(cfi);
            }
        }
        Ok(value)
    }

    /// **分配一个机器标签**（v23 M5：替掉 `ExternalLabel::EPILOGUE` 哨兵）。
    ///
    /// id 落在 [`LabelRef::MACHINE_LABEL_BASE`] 之上的独立区间，与 IR 块 id 天然分离，
    /// 因此"要几个有几个"；调用方在自己的位置 `bind_label` 它即可（前向引用由 pending
    /// fixup 兜住）。
    pub fn new_label(&mut self) -> LabelRef {
        let n = self.next_machine_label;
        self.next_machine_label += 1;
        LabelRef::Machine(n)
    }

    pub fn set_patcher(&mut self, patcher: Arc<dyn RelocPatcher>) {
        self.patcher = Some(patcher);
    }

    /// 符号表在发射前从本函数 lowering 交付，不能从 ISA 或编号拼写补造。
    pub fn set_address_symbols(&mut self, symbols: Arc<[SymbolRef]>) -> Result<(), crate::IrError> {
        if self.origin.is_some() || self.offset() != 0 {
            return Err(crate::IrError::Emit(
                "address symbols must be delivered before emission".into(),
            ));
        }
        self.address_symbols = symbols;
        Ok(())
    }

    pub fn address_symbol(&self, token: i64) -> Result<SymbolRef, crate::IrError> {
        let index = token
            .checked_neg()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| usize::try_from(i).ok())
            .ok_or_else(|| crate::IrError::Emit("invalid address symbol token".into()))?;
        self.address_symbols
            .get(index)
            .cloned()
            .ok_or_else(|| crate::IrError::Emit("address symbol token was not delivered".into()))
    }

    /// 后端在序言开始前提交入口与寄存器映射，缺省不生成 CFI。
    pub fn start_cfi(
        &mut self,
        description: impl Into<std::sync::Arc<crate::machine::cfi::CfiDescription>>,
    ) -> Result<(), crate::IrError> {
        if self.cfi.is_some() || self.offset() != 0 {
            return Err(crate::IrError::Emit(
                "CFI must start once at function entry".into(),
            ));
        }
        let description = description.into();
        description.validate().map_err(crate::IrError::Emit)?;
        self.cfi = Some(crate::machine::cfi::CfiRecorder::new_arc(description));
        Ok(())
    }

    pub fn cfi_event(
        &mut self,
        event: crate::machine::cfi::CfiEvent,
    ) -> Result<(), crate::IrError> {
        let offset = self.offset();
        if let Some(cfi) = &mut self.cfi {
            cfi.event(offset, event).map_err(crate::IrError::Emit)?;
        }
        Ok(())
    }

    pub fn take_cfi(&mut self) -> Result<Option<crate::machine::cfi::FunctionCfi>, crate::IrError> {
        if self.origin.is_some() {
            return Err(crate::IrError::Emit(
                "cannot finalize CFI inside an emission transaction".into(),
            ));
        }
        self.cfi
            .take()
            .map(|cfi| cfi.finish(self.offset()))
            .transpose()
            .map_err(crate::IrError::Emit)
    }

    // ── raw byte emission ──

    pub fn put1(&mut self, b: u8) {
        self.data.push(b);
    }

    pub fn put2(&mut self, v: u16) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put4(&mut self, v: u32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put8(&mut self, v: u64) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put_bytes(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    /// Current offset in the code buffer (next write position).
    pub fn offset(&self) -> usize {
        self.origin.unwrap_or(0) + self.data.len()
    }

    /// View emitted bytes so far (before fixup resolution).
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    // ── label management ──

    /// 每轮完整布局使用同一组稳定序号；事务继承选择，不能改变父级策略。
    pub fn set_label_relaxations(&mut self, selected: std::collections::BTreeSet<usize>) {
        assert!(self.origin.is_none() && self.data.is_empty());
        self.label_relaxations = Arc::new(selected);
    }

    /// 注册一条可松弛分支。原形先发射；范围不成立时下轮才选目标声明的长形式。
    /// 两种形式都在追加事务中提交，失败不能消耗序号或泄漏机器标签。
    pub fn label_sequence<T, E>(
        &mut self,
        emit: impl FnOnce(&mut Self, bool) -> Result<T, E>,
    ) -> Result<T, E> {
        self.transaction(|sink| {
            let id = sink.next_label_sequence;
            sink.next_label_sequence += 1;
            let long = sink.label_relaxations.contains(&id);
            let start = sink.offset();
            let value = emit(sink, long)?;
            if !long {
                sink.short_label_sequences.push((id, start..sink.offset()));
            }
            Ok(value)
        })
    }

    /// 用最终标签和正式补丁器验证短形式，不能按字段字节数猜有效分支位宽。
    /// 只检查可替换的局部分支；未绑定标签等结构错误直接拒绝。
    pub fn required_label_relaxations(
        &self,
    ) -> Result<Option<std::collections::BTreeSet<usize>>, String> {
        if self.origin.is_some() {
            return Err("cannot validate layout inside an emission transaction".into());
        }
        if self.short_label_sequences.is_empty() {
            return Ok(None);
        }
        let mut selected = (*self.label_relaxations).clone();
        let mut code = self.data.clone();
        let sequences: std::collections::BTreeMap<_, _> = self
            .short_label_sequences
            .iter()
            .map(|(id, range)| (range.start, (*id, range.end)))
            .collect();
        for (label, relocation) in &self.pending {
            let Some((_, (id, _))) = sequences
                .range(..=relocation.offset)
                .next_back()
                .filter(|entry| relocation.offset < entry.1.1)
            else {
                continue;
            };
            let target = self
                .labels
                .get(label)
                .ok_or_else(|| format!("unresolved relaxation label {label:?}"))?;
            let target =
                u64::try_from(*target).map_err(|_| "label offset exceeds address capacity")?;
            if relocation.kind.is_absolute()
                || relocation.kind.needs_got()
                || relocation.kind.tls_kind().is_some()
            {
                return Err("label relaxation requires a direct relative relocation".into());
            }
            if crate::relocation::apply(&mut code, relocation, target, 0, self.patcher.as_deref())
                .is_err()
            {
                selected.insert(*id);
            }
        }
        Ok((selected != *self.label_relaxations).then_some(selected))
    }

    /// Bind a label at the current offset.
    pub fn bind_label(&mut self, label: impl Into<LabelRef>) {
        let label: LabelRef = label.into();
        self.labels.insert(label, self.offset());
    }

    /// Record a label reference at `patch_offset` for later fixup.
    pub fn use_label_at(
        &mut self,
        patch_offset: usize,
        label: impl Into<LabelRef>,
        kind: RelocKind,
    ) {
        self.use_label_at_ex(patch_offset, label, kind, None, 0);
    }

    /// 内部与外部引用使用相同的语义名和 addend，避免局部标签丢失目标变换。
    pub fn use_label_at_ex(
        &mut self,
        offset: usize,
        label: impl Into<LabelRef>,
        kind: RelocKind,
        semantic: Option<&str>,
        addend: i64,
    ) {
        self.pending.push((
            label.into(),
            Relocation {
                offset,
                kind,
                endian: self.endian,
                reloc: semantic.map_or_else(ImmStr::default, ImmStr::from),
                symbol: SymbolRef::CodeOffset(0),
                addend,
            },
        ));
    }

    /// Record a relocation entry.
    pub fn add_reloc(&mut self, offset: usize, kind: RelocKind, symbol: SymbolRef, addend: i64) {
        self.add_reloc_ex(offset, kind, None, symbol, addend);
    }

    /// Record a relocation entry with the **ISA reloc 语义名**（`[asm.reloc.<名>]`；
    /// v27 M6-98）。对象层按"格式 + 语义名"查目标约定的链接器重定位类型表；
    /// 未命名的重定位走对象库的 Generic 映射（x86 现状）。
    pub fn add_reloc_ex(
        &mut self,
        offset: usize,
        kind: RelocKind,
        reloc: Option<&str>,
        symbol: SymbolRef,
        addend: i64,
    ) {
        self.relocs.push(Relocation {
            offset,
            kind,
            endian: self.endian,
            reloc: reloc.map_or_else(ImmStr::default, ImmStr::from),
            symbol,
            addend,
        });
    }

    // ── finalization ──

    /// 相对标签可在发射期解析；绝对标签必须保留到最终布局后。
    /// 字节与重定位一起返回，调用者不能提前复制而漏掉局部绝对引用。
    ///
    /// Returns an error if a referenced label was never bound.
    /// Errors are returned as `String` for use with `IrError::Emit`.
    pub fn finish(mut self) -> Result<(Vec<u8>, Vec<Relocation>), String> {
        if self.origin.is_some() {
            return Err("cannot finalize an emission transaction".into());
        }
        for (label, mut relocation) in self.pending {
            let target = self.labels.get(&label).ok_or_else(|| {
                format!(
                    "unresolved label {:?} (id {}) referenced at offset {}",
                    label,
                    label.id(),
                    relocation.offset
                )
            })?;

            let target =
                u64::try_from(*target).map_err(|_| "label offset exceeds address capacity")?;
            relocation.symbol = SymbolRef::CodeOffset(target);
            if relocation.kind.tls_kind().is_some() {
                return Err("TLS relocation cannot refer to a function-local code label".into());
            }
            if relocation.kind.is_absolute() || relocation.kind.needs_got() {
                self.relocs.push(relocation);
                continue;
            }
            crate::relocation::apply(
                &mut self.data,
                &relocation,
                target,
                0,
                self.patcher.as_deref(),
            )
            .map_err(|error| {
                // 范围错误必须保留实际布局与声明身份，避免只能重新输出全部
                // 指令和分配结果来猜测是条件分支、调用还是地址字段溢出。
                format!(
                    "{error}; local relocation: site={}, target={target}, addend={}, kind={:?}, semantic={:?}, code_bytes={}",
                    relocation.offset,
                    relocation.addend,
                    relocation.kind,
                    relocation.reloc,
                    self.data.len(),
                )
            })?;
        }

        self.relocs.sort_by_key(|r| r.offset);
        Ok((self.data, self.relocs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_label_sequence_rolls_back_bytes_labels_and_stable_ids() {
        let mut sink = CodeSink::new(Endianness::Little);
        sink.set_label_relaxations(std::collections::BTreeSet::from([0]));
        let first = sink.new_label();
        let result: Result<(), ()> = sink.label_sequence(|sink, long| {
            assert!(long);
            let temporary = sink.new_label();
            sink.bind_label(temporary);
            sink.put1(0xaa);
            Err(())
        });
        assert!(result.is_err());
        assert!(sink.bytes().is_empty());
        assert_eq!(sink.new_label().id(), first.id() + 1);
        sink.label_sequence(|sink, long| -> Result<(), ()> {
            assert!(long, "失败的事务不能消耗第0条分支的选择");
            sink.put1(0xbb);
            Ok(())
        })
        .unwrap();
        assert_eq!(sink.finish().unwrap().0, [0xbb]);
    }

    #[test]
    fn unbound_relaxable_label_is_a_structural_error() {
        let mut sink = CodeSink::new(Endianness::Big);
        let label = sink.new_label();
        sink.label_sequence(|sink, long| -> Result<(), ()> {
            assert!(!long);
            let offset = sink.offset();
            sink.put1(0);
            sink.use_label_at(offset, label, RelocKind::relative(1, 0));
            Ok(())
        })
        .unwrap();
        assert!(
            sink.required_label_relaxations()
                .unwrap_err()
                .contains("unresolved")
        );
    }

    /// **机器标签由 `new_label` 分配**（v23 M5：替掉 `ExternalLabel::EPILOGUE` 哨兵）。
    ///
    /// 钉三件事：① 每次分配都不同（"要几个有几个"）；② id 落在独立区间，与 IR 块 id
    /// 不可能相撞（这是哨兵时代要 `debug_assert` 才能守的事）；③ id ↔ 标签**互转闭环**
    /// ——编码器把 id 写进指令字段、`use_label_at` 再从数字还原，这条边界错了会静默把
    /// 分支指向别的块。
    #[test]
    fn machine_labels_are_allocated_uniquely_and_round_trip() {
        let mut sink = CodeSink::new(forge_ir::Endianness::Little);
        let a = sink.new_label();
        let b = sink.new_label();
        assert_ne!(a, b, "两次分配必须是不同的标签");
        assert_ne!(a.id(), b.id(), "id 也必须不同（它是 fixup 的查找键）");

        assert!(
            a.id() >= LabelRef::MACHINE_LABEL_BASE,
            "机器标签 id 必须落在独立区间（{:#X}）",
            LabelRef::MACHINE_LABEL_BASE
        );
        // 真实函数的块数远小于基址——取一个远超实际的上界做代表性检查。
        for block in 0..4096u32 {
            assert_ne!(
                LabelRef::Block(Block::new(block)).id(),
                a.id(),
                "块 {block} 的 id 与机器标签撞了"
            );
        }
        assert_eq!(LabelRef::from_id(a.id()), a, "id → 标签必须闭环");
        assert_eq!(LabelRef::from_id(b.id()), b);
        let blk = LabelRef::Block(Block::new(7));
        assert_eq!(LabelRef::from_id(blk.id()), blk, "IR 块同样闭环");
    }

    /// **前向引用**：先发一条指向机器标签的引用、之后再绑定 ⇒ `finish` 必须打上补丁。
    ///
    /// 这正是删掉"发射次序 hack"后依赖的性质（统一尾声在所有 return 块之后发射）。
    #[test]
    fn forward_machine_label_reference_is_resolved() {
        let mut sink = CodeSink::new(forge_ir::Endianness::Little);
        let epilogue = sink.new_label();
        // 在偏移 4 处写一条 4 字节的相对引用（补丁站点在偏移 4；目标稍后绑定）。
        sink.put1(0x90);
        sink.put1(0x90);
        sink.put1(0x90);
        sink.put1(0x90);
        let site = sink.offset();
        sink.put1(0);
        sink.put1(0);
        sink.put1(0);
        sink.put1(0);
        sink.use_label_at(site, epilogue, RelocKind::relative(4, -4));
        // 中间再塞 8 字节，然后绑定尾声标签。
        for _ in 0..8 {
            sink.put1(0x90);
        }
        sink.bind_label(epilogue);
        let (code, relocs) = sink.finish().expect("前向机器标签必须能解析");
        assert!(relocs.is_empty());
        // 目标偏移 16，站点 4 ⇒ 相对 4 字节 = 16 - 4 - 4 = 8。
        assert_eq!(
            &code[site..site + 4],
            &8i32.to_le_bytes(),
            "前向引用应打成 target - site - 4"
        );
    }

    #[test]
    fn generic_big_endian_label_keeps_site_and_addend() {
        let mut sink = CodeSink::new(Endianness::Big);
        let label = sink.new_label();
        sink.put_bytes(&[0xaa, 0xff, 0xff, 0xff, 0x55]);
        sink.use_label_at_ex(1, label, RelocKind::relative(3, -3), None, 257);
        sink.bind_label(label);
        let (code, relocs) = sink.finish().unwrap();
        assert!(relocs.is_empty());
        assert_eq!(code, [0xaa, 0, 1, 2, 0x55]); // 5+257-1-3=258。
    }
}
