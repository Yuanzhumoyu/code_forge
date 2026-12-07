//! 帧发射事件生成 CFI；不扫描机器码，也不按 ISA 名称寻找注册器。
//!
//! 指令结束地址是规则生效点。栈坐标以 CFA 为原点，用有符号字节承载，
//! 不把宿主指针宽度、保存槽宽度或 DWARF 寄存器号混为一谈。
use forge_ir::PReg;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CfiOp {
    DefCfa {
        register: u32,
        offset: i64,
    },
    SaveReg {
        register: u32,
        offset: i64,
        bytes: u16,
        register_bytes: u16,
    },
    SameValue(u32),
    /// 整列无法恢复（例如只恢复窄视图后，高位仍不属于调用者）。
    Undefined(u32),
    RememberState,
    RestoreState,
}

/// 每个函数自带入口契约；同一对象可以包含不同调用入口的 CIE。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfiEntry {
    pub stack_register: u32,
    pub frame_register: Option<u32>,
    pub return_register: u32,
    pub cfa_offset: i64,
    /// None 表示返回地址仍在返回寄存器中；Some 为 CFA 相对地址。
    pub return_offset: Option<i64>,
    pub return_bytes: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionCfi {
    pub entry: CfiEntry,
    pub rows: Vec<(u32, Vec<CfiOp>)>,
}

impl FunctionCfi {
    pub fn validate(&self, code_size: u64) -> Result<(), String> {
        if self.entry.return_bytes == 0 {
            return Err("CFI return register width must be positive".into());
        }
        let mut previous = 0;
        let mut depth = 0u32;
        for (offset, ops) in &self.rows {
            if *offset < previous || u64::from(*offset) > code_size {
                return Err("CFI rows are unordered or outside function".into());
            }
            previous = *offset;
            for op in ops {
                match op {
                    CfiOp::SaveReg {
                        bytes,
                        register_bytes,
                        ..
                    } if *bytes == 0 || bytes > register_bytes => {
                        return Err("CFI saved view exceeds register width".into());
                    }
                    CfiOp::RememberState => depth += 1,
                    CfiOp::RestoreState => {
                        depth = depth.checked_sub(1).ok_or("CFI state stack underflow")?;
                    }
                    _ => {}
                }
            }
        }
        if depth != 0 {
            return Err("CFI state stack is unbalanced".into());
        }
        Ok(())
    }
}

/// 同一 DWARF 列可以有不同物理视图；保存 D 视图不能宣称整个 Q 列有效。
#[derive(Debug, Clone)]
pub struct CfiRegister {
    pub physical: PReg,
    pub column: u32,
    pub bytes: u16,
}

#[derive(Debug, Clone)]
pub struct CfiDescription {
    pub topology: forge_ir::RegTopology,
    pub entry: CfiEntry,
    pub registers: Vec<CfiRegister>,
}

impl CfiDescription {
    /// 手写后端与 DSL 后端共用同一入口校验，不能只信任生成器检查过映射。
    pub fn validate(&self) -> Result<(), String> {
        if self.entry.return_bytes == 0 {
            return Err("CFI return width must be positive".into());
        }
        for (index, reg) in self.registers.iter().enumerate() {
            let storage = self
                .topology
                .get(reg.physical)
                .ok_or("CFI undeclared physical view")?;
            if reg.physical.class.bytes() == 0 || reg.physical.class.bytes() > reg.bytes {
                return Err("CFI physical view exceeds column width".into());
            }
            // 部分列必须有完整视图说明列的起点；否则一个高位子视图会被误写成低位前缀。
            // 列本身可以位于资源内的非零偏移，不要求寄存器资源从 bit 0 起才可展开。
            if !self.registers.iter().any(|whole| {
                whole.column == reg.column
                    && whole.physical.class.bytes() == reg.bytes
                    && self.topology.get(whole.physical).is_some_and(|s| {
                        s.value.resource == storage.value.resource
                            && s.value.start == storage.value.start
                    })
            }) {
                return Err(
                    "CFI partial column requires a complete view at the same origin".into(),
                );
            }
            for previous in &self.registers[..index] {
                let prior = self.topology.require(previous.physical).value;
                // 当前 CFI 保存规则描述列的低位前缀；高位子视图不可冒充该前缀。
                let alias =
                    prior.resource == storage.value.resource && prior.start == storage.value.start;
                if previous.column == reg.column && (!alias || previous.bytes != reg.bytes)
                    || alias
                        && (previous.column != reg.column
                            || previous.physical.class.bytes() == reg.physical.class.bytes())
                {
                    return Err("CFI ambiguous physical register mapping".into());
                }
            }
        }
        let complete = |column, bytes: Option<u16>| {
            self.registers.iter().any(|r| {
                r.column == column
                    && r.physical.class.bytes() == r.bytes
                    && bytes.is_none_or(|n| n == r.bytes)
            })
        };
        if !complete(self.entry.stack_register, None)
            || self
                .entry
                .frame_register
                .is_some_and(|r| !complete(r, None))
            || self.entry.return_offset.is_none()
                && !complete(self.entry.return_register, Some(self.entry.return_bytes))
        {
            return Err("CFI entry register requires a complete physical view".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CfiEvent {
    /// SP 的实际增量（分配向下增长的栈时为负）。
    AdjustSp(i64),
    SetFp(i64),
    SetSpFromFp,
    Save {
        reg: PReg,
        from_fp: bool,
        offset: i64,
    },
    Restore(PReg),
    RememberState,
    RestoreState,
}

#[derive(Clone)]
struct State {
    sp: i64,
    fp: Option<i64>,
    use_fp: bool,
}

pub(crate) struct CfiRecorder {
    description: std::sync::Arc<CfiDescription>,
    function: FunctionCfi,
    state: State,
    states: Vec<State>,
}

impl CfiRecorder {
    #[cfg(test)]
    pub fn new(description: CfiDescription) -> Self {
        Self::new_arc(std::sync::Arc::new(description))
    }

    /// 生成物/宿主已有共享描述时不再克隆整份拓扑与寄存器清单。
    pub fn new_arc(description: std::sync::Arc<CfiDescription>) -> Self {
        Self {
            function: FunctionCfi {
                entry: description.entry.clone(),
                rows: Vec::new(),
            },
            state: State {
                sp: description.entry.cfa_offset,
                fp: None,
                use_fp: false,
            },
            states: Vec::new(),
            description,
        }
    }

    /// 发射事务共享不可变目标描述，只复制当前状态，不复制已有 CFI 行。
    /// 暂存行仍使用函数绝对 PC，提交时不需要再修正地址。
    pub(crate) fn stage(&self) -> Self {
        Self {
            description: self.description.clone(),
            function: FunctionCfi {
                entry: self.function.entry.clone(),
                rows: Vec::new(),
            },
            state: self.state.clone(),
            states: self.states.clone(),
        }
    }

    pub(crate) fn append(&mut self, staged: Self) {
        self.state = staged.state;
        self.states = staged.states;
        for (offset, ops) in staged.function.rows {
            if let Some((last, row)) = self.function.rows.last_mut()
                && *last == offset
            {
                row.extend(ops);
            } else {
                self.function.rows.push((offset, ops));
            }
        }
    }

    fn register(&self, physical: PReg) -> Result<&CfiRegister, String> {
        let storage = self
            .description
            .topology
            .get(physical)
            .ok_or("CFI undeclared event view")?;
        self.description
            .registers
            .iter()
            .find(|r| self.description.topology.require(r.physical).value == storage.value)
            .ok_or_else(|| format!("CFI has no DWARF mapping for {physical:?}"))
    }

    pub fn event(&mut self, offset: usize, event: CfiEvent) -> Result<(), String> {
        let mut ops = Vec::new();
        let entry = &self.description.entry;
        match event {
            CfiEvent::AdjustSp(delta) => {
                self.state.sp = self.state.sp.checked_sub(delta).ok_or("CFI SP overflow")?;
                if !self.state.use_fp {
                    ops.push(CfiOp::DefCfa {
                        register: entry.stack_register,
                        offset: self.state.sp,
                    });
                }
            }
            CfiEvent::SetFp(delta) => {
                let fp = self.state.sp.checked_sub(delta).ok_or("CFI FP overflow")?;
                self.state.fp = Some(fp);
                self.state.use_fp = true;
                ops.push(CfiOp::DefCfa {
                    register: entry.frame_register.ok_or("CFI frame register missing")?,
                    offset: fp,
                });
            }
            CfiEvent::SetSpFromFp => {
                self.state.sp = self.state.fp.ok_or("CFI FP is not established")?;
            }
            CfiEvent::Save {
                reg,
                from_fp,
                offset,
            } => {
                let mapping = self.register(reg)?;
                let base = if from_fp {
                    self.state.fp.ok_or("CFI FP is not established")?
                } else {
                    self.state.sp
                };
                ops.push(CfiOp::SaveReg {
                    register: mapping.column,
                    offset: offset.checked_sub(base).ok_or("CFI save offset overflow")?,
                    bytes: reg.class.bytes(),
                    register_bytes: mapping.bytes,
                });
            }
            CfiEvent::Restore(reg) => {
                let mapping = self.register(reg)?;
                let column = mapping.column;
                let complete = mapping.bytes == reg.class.bytes();
                // 恢复 FP 的指令结束后，它已属于调用者，CFA 必须切回本帧 SP。
                if Some(column) == entry.frame_register && self.state.use_fp {
                    self.state.use_fp = false;
                    ops.push(CfiOp::DefCfa {
                        register: entry.stack_register,
                        offset: self.state.sp,
                    });
                }
                ops.push(if complete {
                    CfiOp::SameValue(column)
                } else {
                    CfiOp::Undefined(column)
                });
            }
            CfiEvent::RememberState => {
                self.states.push(self.state.clone());
                ops.push(CfiOp::RememberState);
            }
            CfiEvent::RestoreState => {
                self.state = self.states.pop().ok_or("CFI state stack underflow")?;
                ops.push(CfiOp::RestoreState);
            }
        }
        if !ops.is_empty() {
            let offset = u32::try_from(offset).map_err(|_| "CFI code offset overflow")?;
            if let Some((last, row)) = self.function.rows.last_mut()
                && *last == offset
            {
                row.extend(ops);
            } else {
                self.function.rows.push((offset, ops));
            }
        }
        Ok(())
    }

    pub fn finish(self, code_size: usize) -> Result<FunctionCfi, String> {
        self.function.validate(code_size as u64)?;
        Ok(self.function)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::RegClass;

    fn topology(slots: &[u32]) -> forge_ir::RegTopology {
        forge_ir::RegTopology::new(slots.iter().map(|&n| {
            let region = forge_ir::RegRegion::new(n, 0, 16);
            (
                PReg::new(n, RegClass::GPR(16)),
                forge_ir::RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }

    #[test]
    fn partial_columns_require_the_same_origin_as_their_complete_view() {
        for bits in [8, 16, 32] {
            let whole = PReg::new(400, RegClass::GPR(bits * 2));
            let part = PReg::new(91, RegClass::FPR(bits));
            for (offset, valid) in [(0, true), (u32::from(bits), false)] {
                let mut description = CfiDescription {
                    topology: forge_ir::RegTopology::new(
                        [
                            (
                                whole,
                                forge_ir::RegRegion::new(7, 100, 100 + u32::from(bits) * 2),
                            ),
                            (
                                part,
                                forge_ir::RegRegion::new(
                                    7,
                                    100 + offset,
                                    100 + offset + u32::from(bits),
                                ),
                            ),
                        ]
                        .map(|(p, r)| (p, forge_ir::RegStorage::new(r, r))),
                    )
                    .unwrap(),
                    entry: CfiEntry {
                        stack_register: 1,
                        frame_register: None,
                        return_register: 1,
                        cfa_offset: 0,
                        return_offset: None,
                        return_bytes: whole.class.bytes(),
                    },
                    registers: vec![
                        CfiRegister {
                            physical: whole,
                            column: 1,
                            bytes: whole.class.bytes(),
                        },
                        CfiRegister {
                            physical: part,
                            column: 1,
                            bytes: whole.class.bytes(),
                        },
                    ],
                };
                assert_eq!(description.validate().is_ok(), valid);
                description.registers.remove(0);
                assert!(description.validate().is_err());
            }
        }
    }

    #[test]
    fn handwritten_descriptions_reject_incomplete_or_ambiguous_entry_registers() {
        let mut description = CfiDescription {
            topology: topology(&[2, 7]),
            entry: CfiEntry {
                stack_register: 807,
                frame_register: None,
                return_register: 900,
                cfa_offset: 0,
                return_offset: None,
                return_bytes: 2,
            },
            registers: vec![
                CfiRegister {
                    physical: PReg::new(7, RegClass::GPR(16)),
                    column: 807,
                    bytes: 2,
                },
                CfiRegister {
                    physical: PReg::new(2, RegClass::GPR(16)),
                    column: 900,
                    bytes: 2,
                },
            ],
        };
        description.validate().unwrap();
        description.registers[1].bytes = 4;
        assert!(description.validate().is_err());
        description.registers[1].bytes = 2;
        description.registers[1].column = 807;
        assert!(description.validate().is_err());
        description.registers[1].column = 900;
        description.registers.push(description.registers[0].clone());
        assert!(description.validate().is_err());
    }

    #[test]
    fn inline_epilogues_restore_body_state_for_following_blocks() {
        let fp = PReg::new(6, RegClass::GPR(16));
        let mut recorder = CfiRecorder::new(CfiDescription {
            topology: topology(&[6]),
            entry: CfiEntry {
                stack_register: 807,
                frame_register: Some(706),
                return_register: 999,
                cfa_offset: 2,
                return_offset: Some(-2),
                return_bytes: 2,
            },
            registers: vec![CfiRegister {
                physical: fp,
                column: 706,
                bytes: 2,
            }],
        });
        recorder.event(1, CfiEvent::AdjustSp(-2)).unwrap();
        recorder
            .event(
                1,
                CfiEvent::Save {
                    reg: fp,
                    from_fp: false,
                    offset: 0,
                },
            )
            .unwrap();
        recorder.event(2, CfiEvent::SetFp(0)).unwrap();
        recorder.event(3, CfiEvent::AdjustSp(-23)).unwrap();
        for base in [10, 20] {
            recorder.event(base, CfiEvent::RememberState).unwrap();
            recorder.event(base + 1, CfiEvent::SetSpFromFp).unwrap();
            recorder.event(base + 2, CfiEvent::AdjustSp(2)).unwrap();
            recorder.event(base + 2, CfiEvent::Restore(fp)).unwrap();
            recorder.event(base + 3, CfiEvent::RestoreState).unwrap();
        }
        let cfi = recorder.finish(30).unwrap();
        for pc in [12, 22] {
            assert_eq!(
                cfi.rows.iter().find(|(at, _)| *at == pc).unwrap().1,
                vec![
                    CfiOp::DefCfa {
                        register: 807,
                        offset: 2
                    },
                    CfiOp::SameValue(706)
                ]
            );
        }
        let mut invalid = cfi.clone();
        invalid.rows.push((31, vec![]));
        assert!(invalid.validate(30).is_err());
        invalid.rows = vec![(0, vec![CfiOp::RestoreState])];
        assert!(invalid.validate(30).is_err());
        invalid.rows = vec![(0, vec![CfiOp::RememberState])];
        assert!(invalid.validate(30).is_err());
        invalid.rows = vec![(
            0,
            vec![CfiOp::SaveReg {
                register: 706,
                offset: -2,
                bytes: 8,
                register_bytes: 2,
            }],
        )];
        assert!(invalid.validate(30).is_err());
    }
}
