//! 汇编约束消费目标声明的寄存器集合；编码号、值载体与文本视图分别建模。
use super::reg_info::{RegisterView, TargetRegInfo};
use forge_ir::{IrError, PReg, PhysReg, RegClass, RegTopology};
use std::sync::Arc;

/// 类名属于源语言约束，carrier 是机器搬运载体，spelling 决定无修饰模板的视图。
/// 指定 slots 时只允许该子集；修饰符通过物理存储关系选择另一视图，禁止拼接名字。
#[derive(Clone, Debug)]
pub struct AsmRegisterClass {
    pub name: &'static str,
    pub carrier: RegClass,
    pub spelling: RegClass,
    /// 有效输入位宽与文本视图分开：某些目标的向量名字来自较窄的具名视图。
    pub max_bits: u16,
    pub slots: Vec<u32>,
    pub modifiers: Vec<(char, RegClass)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    In,
    Out,
    InOut,
    Clobber,
}

impl Role {
    pub fn input(self) -> bool {
        matches!(self, Self::In | Self::InOut)
    }
    pub fn output(self) -> bool {
        matches!(self, Self::Out | Self::InOut)
    }
}

#[derive(Clone, Debug)]
pub struct AsmOperand {
    pub role: Role,
    pub register: Option<PReg>,
    pub class: Option<Arc<AsmRegisterClass>>,
    pub max_bits: u16,
}

/// 单次编译的不可变目录；合法化与机器展开使用相同选择，不依赖块遍历顺序。
#[derive(Clone)]
pub struct AsmRegisterFile {
    views: Vec<RegisterView>,
    pub topology: RegTopology,
    classes: Vec<Arc<AsmRegisterClass>>,
}

impl AsmRegisterFile {
    /// 程序化目标同样使用这份目录；视图和存储须来自该目标的同一声明。
    pub fn new(
        views: Vec<RegisterView>,
        topology: RegTopology,
        classes: Vec<AsmRegisterClass>,
    ) -> Self {
        Self {
            views,
            topology,
            classes: classes.into_iter().map(Arc::new).collect(),
        }
    }
    pub fn from_target<R: PhysReg>(target: &dyn TargetRegInfo<Reg = R>) -> Self {
        Self::new(
            target.register_views(),
            target.register_topology(),
            target.asm_register_classes(),
        )
    }

    pub fn resolve(&self, constraints: &str) -> Result<Vec<AsmOperand>, IrError> {
        let mut specs = Vec::new();
        for part in constraints.split(';').filter(|s| !s.is_empty()) {
            let Some((role, choice)) = part.split_once(',') else {
                return Err(IrError::Semantic("invalid asm constraint".into()));
            };
            let role = match role {
                "i" => Role::In,
                "o" => Role::Out,
                "io" => Role::InOut,
                "c" => Role::Clobber,
                _ => return Err(IrError::Semantic(format!("invalid asm role {role:?}"))),
            };
            let class_name = if choice == "g" {
                Some("reg")
            } else {
                choice.strip_prefix('@')
            };
            let class = class_name
                .map(|name| {
                    self.classes
                        .iter()
                        .find(|c| c.name == name)
                        .cloned()
                        .ok_or_else(|| {
                            forge_ir::inline_asm_gap(format!(
                                "target catalog has no asm register class {name:?}"
                            ))
                        })
                })
                .transpose()?;
            let register = if class.is_some() {
                None
            } else {
                // rustc 的显式寄存器名可以是目标的族别名（如 ax 指向完整整数载体）。
                // 别名先于同拼写的窄主名；优先级由目标目录声明，不按架构名称猜测。
                self.views
                    .iter()
                    .find(|view| {
                        view.aliases
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(choice))
                    })
                    .or_else(|| {
                        self.views
                            .iter()
                            .find(|view| view.name.eq_ignore_ascii_case(choice))
                    })
                    .map(|v| v.physical)
            };
            // clobber_abi 可包含目标没有分配能力的文件；它们不承载任何活值。
            if register.is_none() && class.is_none() && role != Role::Clobber {
                // 值操作数点名的寄存器不在目标目录里：这是目标数据/使用错误，
                // 不是能力缺口（缺口走同一函数上游的目录缺失分支）。
                return Err(IrError::Semantic(format!(
                    "unknown asm register {choice:?}"
                )));
            }
            // 显式非整数寄存器可以有完整向量视图；名字所在的标量视图不限制载体容量。
            let max_bits = class.as_ref().map_or_else(
                || {
                    register.map_or(0, |reg| {
                        if reg.class.is_int() {
                            return reg.class.bits();
                        }
                        let source = self.topology.require(reg).value;
                        self.topology
                            .views()
                            .into_iter()
                            .filter(|(_, s)| {
                                s.value.resource == source.resource && s.value.start == source.start
                            })
                            .map(|(p, _)| p.class.bits())
                            .max()
                            .unwrap_or(reg.class.bits())
                    })
                },
                |class| class.max_bits,
            );
            specs.push(AsmOperand {
                role,
                register,
                class,
                max_bits,
            });
        }
        let named: Vec<_> = specs.iter().filter_map(|s| s.register).collect();
        let mut chosen = Vec::new();
        for spec in &mut specs {
            if let Some(class) = &spec.class {
                let register = class
                    .slots
                    .iter()
                    .map(|&n| PReg::new(n, class.carrier))
                    .find(|&r| {
                        !named
                            .iter()
                            .chain(&chosen)
                            .any(|&other| self.topology.conflicts(r, other))
                    })
                    .ok_or_else(|| {
                        forge_ir::inline_asm_gap(format!(
                            "asm register class {:?} has no free register",
                            class.name
                        ))
                    })?;
                spec.register = Some(register);
            }
            if let Some(reg) = spec.register {
                if spec.role != Role::Clobber
                    && chosen
                        .iter()
                        .any(|&other| self.topology.conflicts(reg, other))
                {
                    return Err(IrError::Semantic(
                        "asm value operands alias the same physical storage".into(),
                    ));
                }
                // 纯 clobber 和同名输出可以共存；仅值槽参与重复检查。
                if spec.role != Role::Clobber {
                    chosen.push(reg);
                }
            }
        }
        Ok(specs)
    }

    pub fn spelling(
        &self,
        operand: &AsmOperand,
        modifier: Option<char>,
    ) -> Result<&'static str, IrError> {
        let reg = operand
            .register
            .ok_or_else(|| IrError::Semantic("asm operand has no register".into()))?;
        let class = match (&operand.class, modifier) {
            (Some(class), Some(m)) => class
                .modifiers
                .iter()
                .find(|(key, _)| *key == m)
                .map(|(_, c)| *c)
                .ok_or_else(|| {
                    forge_ir::inline_asm_gap(format!(
                        "asm class {:?} has no modifier {m:?}",
                        class.name
                    ))
                })?,
            (Some(class), None) => class.spelling,
            (None, None) => reg.class,
            (None, Some(_)) => {
                return Err(IrError::Semantic(
                    "explicit asm registers cannot have modifiers".into(),
                ));
            }
        };
        let view = self.topology.view_as(reg, class).ok_or_else(|| {
            forge_ir::inline_asm_gap(format!("asm register {reg:?} has no {class:?} view"))
        })?;
        self.views
            .iter()
            .find(|v| v.physical == view)
            .map(|v| v.name)
            .ok_or_else(|| {
                forge_ir::inline_asm_gap(format!("asm register {view:?} has no spelling"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::{RegRegion, RegStorage};

    #[test]
    fn sparse_views_and_restricted_pools_follow_physical_storage() {
        let wide = RegClass::GPR(16);
        let narrow = RegClass::GPR(8);
        let views = [
            ("wide-a", 7, wide, 1),
            ("byte-a", 103, narrow, 1),
            ("wide-b", 31, wide, 2),
            ("byte-b", 211, narrow, 2),
        ];
        let topology = RegTopology::new(views.iter().map(|(_, n, class, resource)| {
            (
                PReg::new(*n, *class),
                RegStorage::new(
                    RegRegion::new(*resource, 0, u32::from(class.bits())),
                    RegRegion::new(*resource, 0, 16),
                ),
            )
        }))
        .unwrap();
        let file = AsmRegisterFile::new(
            views
                .iter()
                .map(|(name, n, class, _)| RegisterView {
                    name,
                    aliases: &[],
                    physical: PReg::new(*n, *class),
                    pinned: false,
                    allocatable: true,
                })
                .collect(),
            topology,
            vec![
                AsmRegisterClass {
                    name: "reg",
                    carrier: wide,
                    spelling: wide,
                    max_bits: wide.bits(),
                    slots: vec![7, 31],
                    modifiers: vec![('s', narrow)],
                },
                AsmRegisterClass {
                    name: "first",
                    carrier: wide,
                    spelling: narrow,
                    max_bits: narrow.bits(),
                    slots: vec![7],
                    modifiers: vec![],
                },
            ],
        );
        let specs = file.resolve("i,@reg;o,byte-a").unwrap();
        assert_eq!(specs[0].register, Some(PReg::new(31, wide)));
        assert_eq!(file.spelling(&specs[0], Some('s')).unwrap(), "byte-b");
        assert!(file.spelling(&specs[0], Some('z')).is_err());
        assert!(file.resolve("i,wide-a;o,byte-a").is_err());
        assert!(file.resolve("i,@first;o,byte-a").is_err());
        assert!(file.resolve("i,wide-a;c,byte-a").is_ok());
    }
}
