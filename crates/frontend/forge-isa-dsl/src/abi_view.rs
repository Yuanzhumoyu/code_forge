//! **机器能力视图**：从一份 ISA 谱里读出"这台机器有什么"——寄存器表、角色声明、
//! 固定用途寄存器、链接寄存器。**不读调用约定**（那是使用者的数据，见 `forge-abi`）。
//!
//! 为什么单独开一层而不是把 `IsaModel` 暴露出去：
//!
//! - CLI（`forge-isa abi …`）与将来的宿主适配器只需要**这一小块**（`AbiTarget` 的
//!   输入面），不需要整个模型；
//! - 寄存器目录由生成器与本视图共用投影，"绑定文件里的名字解析成几号"不依赖
//!   任何后端 crate——这正是"没有宿主也能校验约定"的前提。
//!
//! 目录完整保留声明的具名视图，ABI 下标与编码号独立。新寄存器组无需核心登记。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::dsl::model::{IsaModel, OperandRole, OperandSlot, RegClass, RoleDecl};
use crate::loader::LoadedSpec;

/// 一个具名视图（`index` 是目录下标，`slot` 是编码号）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegEntry {
    pub index: u32,
    /// 编码使用的类内号，可稀疏，不能由 ABI 下标计算。
    pub slot: u32,
    pub name: String,
    /// 类名（诊断/快照用，如 `"GPR(8)"`）。
    pub class: String,
    /// 固定用途，禁止 ABI 参数分配；不包含仅供 scratch 或超出分配上限的视图。
    pub pinned: bool,
    /// 分配器能否长期持有值，与调用边界能否使用独立。
    pub allocatable: bool,
}

/// 单条指令的声明事实，不代表任意操作数均可编码。保留每条候选的扩展与
/// 操作数约束，禁止将不同方向、物理文件或扩展条件折叠成最大位宽。
#[derive(Debug, Clone, PartialEq)]
pub struct InstructionInfo {
    pub name: String,
    /// 控制流／帧角色没有隐含数据宽度；例如 call 不等于“地址宽度的搬运”。
    pub roles: Vec<RoleDecl>,
    pub data_bits: Option<u16>,
    pub requires: Vec<String>,
    pub operands: Vec<OperandInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OperandInfo {
    pub field: String,
    pub role: OperandRole,
    /// 原声明保留寄存器子集、编码映射及立即数范围，不能只留下类别名字。
    pub slot: OperandSlot,
}

/// 一台机器的能力视图。
#[derive(Debug, Clone)]
pub struct MachineView {
    /// 与生成后端相同的资源投影，覆盖具名及无独立名字的值视图。
    pub storage: Vec<StorageEntry>,
    /// 可分配的（类名、编码号）；包含无独立编码名称的值视图。
    pub allocations: Vec<(String, u32)>,
    /// ISA 地址类位宽，独立于主整数寄存器容量；CLI 默认指针模型使用它。
    pub address_bits: u16,
    /// ISA 名（`[meta].name`）。
    pub isa: String,
    /// 谱的来源文件（include 展开后的根 + 各来源；诊断用）。
    pub sources: Vec<PathBuf>,
    /// 完整具名视图目录，不按 GPR/FP 分区。
    pub regs: Vec<RegEntry>,
    /// 名字（含拼写别名）→ 目录下标。
    pub names: BTreeMap<String, u32>,
    /// 固定用途视图下标，已排序去重。
    pub pinned: Vec<u32>,
    /// 溢出 scratch（`[machine].scratch`）。
    pub scratch: Vec<u32>,
    /// 链接寄存器（`[machine].link`）。
    pub link: Option<u32>,
    /// 带语义角色或 data_width 的指令，按名字排序；仅报告声明，不作编译准入。
    pub instructions: Vec<InstructionInfo>,
    /// 视图自身的说明；声明视图不再因超出主文件编号范围被丢弃。
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEntry {
    pub class: String,
    pub slot: u32,
    pub resource: u32,
    pub value: [u32; 2],
    pub write: [u32; 2],
}

impl MachineView {
    pub fn reg_name(&self, index: u32) -> Option<&str> {
        self.regs.get(index as usize).map(|r| r.name.as_str())
    }

    pub fn reg_index(&self, name: &str) -> Option<u32> {
        self.names.get(name).copied()
    }
}

/// 读一份谱并建能力视图。失败 = 人可读诊断（含 `行:列` 的来源映射）。
pub fn inspect(path: &Path) -> Result<MachineView, String> {
    let spec = LoadedSpec::load(path)?;
    let (model, _projection) =
        crate::dsl::parse_and_validate_projected(&spec.text, &Default::default())
            .map_err(|e| crate::render_error_for(&spec, &e))?;
    build(&model, &spec)
}

/// 从已解析的模型建视图（`inspect` 的可测内核）。
pub fn build(model: &IsaModel, spec: &LoadedSpec) -> Result<MachineView, String> {
    let addr = model.addr_class()?;
    let inventory = crate::dsl::register_alloc::inventory(model)?;
    let mut regs = Vec::new();
    let mut names = BTreeMap::new();
    // 每个具名视图保留自身宽度和编码号；EAX 不再被改写成 RAX 的容量。
    for view in &inventory.views {
        let index = regs.len() as u32;
        for name in std::iter::once(&view.name).chain(&view.aliases) {
            // 主名由模型保证唯一；汇编短别名可能跨宽度同名，不覆盖已有绑定。
            names.entry(name.clone()).or_insert(index);
        }
        regs.push(RegEntry {
            index,
            name: view.name.clone(),
            class: format!("{:?}", view.class),
            slot: view.slot,
            pinned: view.pinned,
            allocatable: view.allocatable,
        });
    }
    let index_of = |physical: (RegClass, u32)| {
        inventory
            .views
            .iter()
            .position(|v| (v.class, v.slot) == physical)
            .map(|i| i as u32)
    };
    let pinned = regs.iter().filter(|r| r.pinned).map(|r| r.index).collect();
    let scratch = inventory
        .scratch
        .iter()
        .copied()
        .filter_map(index_of)
        .collect();
    let link = inventory.link.and_then(index_of);
    let allocations = inventory
        .allocations
        .into_iter()
        .flat_map(|a| {
            a.slots
                .into_iter()
                .map(move |slot| (format!("{:?}", a.class), slot))
        })
        .collect();

    let infos = crate::dsl::codegen::collect_inst_infos(model)?;
    // build 也可接收已解析的模型，派生失败必须传播，不能报告成“没有能力”。
    crate::dsl::codegen::moves::MoveTable::collect(&infos)?;
    let mut instructions: Vec<_> = infos
        .iter()
        .filter(|info| info.inst.data_width.is_some() || !info.inst.roles.is_empty())
        .map(|info| InstructionInfo {
            name: info.inst.name.clone(),
            roles: info.inst.roles.clone(),
            data_bits: info.inst.data_width,
            requires: info.inst.requires.clone(),
            operands: info
                .operands
                .iter()
                .map(|(_, field, slot, role)| OperandInfo {
                    field: field.to_string(),
                    role: *role,
                    slot: (*slot).clone(),
                })
                .collect(),
        })
        .collect();
    instructions.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(MachineView {
        storage: crate::dsl::register_alloc::topology(model)?
            .into_iter()
            .map(|s| StorageEntry {
                class: format!("{:?}", s.class),
                slot: s.slot,
                resource: s.resource,
                value: [s.start, s.end],
                write: s.write,
            })
            .collect(),
        allocations,
        address_bits: addr.bits(),
        isa: model.meta.name.clone(),
        sources: spec.sources.clone(),
        regs,
        names,
        pinned,
        scratch,
        link,
        instructions,
        notes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsl::model::{OperandKind, Role};

    #[test]
    fn instruction_facts_preserve_widths_features_files_and_repeated_sources() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../backend/forge-codegen/tests/isa/move_features16.toml");
        let view = inspect(&path).unwrap();
        let instruction = |name| view.instructions.iter().find(|i| i.name == name).unwrap();
        assert_eq!(view.address_bits, 16);
        let narrow = instruction("FLOAT24");
        assert_eq!(narrow.data_bits, Some(24));
        assert_eq!(narrow.requires, ["move.float24"]);
        assert_eq!(
            narrow.operands[0].slot.classes(),
            Some(vec![RegClass::FPR(48)])
        );
        assert_eq!(narrow.operands[0].slot.registers.as_ref().unwrap()["F3"], 3);
        let wide = instruction("FLOAT48");
        assert_eq!(wide.data_bits, Some(48));
        assert!(wide.requires.is_empty());
        assert_eq!(wide.operands.len(), 3);
        assert_eq!(wide.operands[2].field, "same");
        assert_eq!(wide.operands[2].role, OperandRole::In);
        assert_eq!(
            instruction("EXT_MOVE").requires,
            ["move.fast", "move.state"]
        );
        let ret = view
            .instructions
            .iter()
            .find(|i| i.roles.iter().any(|r| r.role() == Role::Ret))
            .unwrap();
        assert_eq!(ret.data_bits, None, "控制流角色不得获得地址宽度");
        assert!(view.instructions.windows(2).all(|w| w[0].name < w[1].name));
    }

    #[test]
    fn narrow_vectors_masks_and_memory_directions_remain_distinct() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../backend/forge-codegen/tests/isa/entry_receive32.toml");
        let view = inspect(&path).unwrap();
        let instruction = |name| view.instructions.iter().find(|i| i.name == name).unwrap();
        for (name, bits, class) in [
            ("FLOAT", 48, RegClass::FPR(48)),
            ("VECTOR", 48, RegClass::VEC(48)),
            ("MASK", 16, RegClass::KReg(16)),
        ] {
            let inst = instruction(name);
            assert_eq!(inst.data_bits, Some(bits));
            assert_eq!(inst.operands[0].slot.classes(), Some(vec![class]));
        }
        let load = instruction("VECTOR_LOAD24");
        assert_eq!(load.data_bits, Some(24));
        assert_eq!(load.operands[0].role, OperandRole::Out);
        assert_eq!(load.operands[1].slot.kind, OperandKind::Mem);
        assert_eq!(load.operands[1].role, OperandRole::In);
    }

    #[test]
    fn invalid_move_declaration_is_an_error_instead_of_an_empty_summary() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../backend/forge-codegen/tests/isa/move_features16.toml");
        let spec = LoadedSpec::load(&path).unwrap();
        let mut model = crate::dsl::parse_and_validate(&spec.text).unwrap();
        model
            .instructions
            .iter_mut()
            .find(|i| i.name == "RET")
            .unwrap()
            .data_width = Some(16);
        let error = build(&model, &spec).unwrap_err();
        assert!(error.contains("data_width"), "{error}");
    }

    #[test]
    fn address_class_does_not_replace_integer_register_capacity() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../isa/x86.toml");
        let spec = LoadedSpec::load(&path).unwrap();
        let mut model = crate::dsl::parse_and_validate(&spec.text).unwrap();
        // 使用真实寄存器别名组，改变独立地址类，不修改主 GPR 文件。
        // 此处仅检验静态能力视图，不宣称该派生目标已有完整 32 位指令发射。
        model.machine.as_mut().unwrap().addr = Some("gpr32".into());
        let view = build(&model, &spec).unwrap();
        assert_eq!(view.address_bits, 32);
        let rax = &view.regs[view.reg_index("RAX").unwrap() as usize];
        let eax = &view.regs[view.reg_index("EAX").unwrap() as usize];
        assert_eq!(rax.class, "GPR(64)");
        assert_eq!(eax.class, "GPR(32)");
        assert_ne!(eax.index, rax.index);
        assert_eq!(eax.slot, rax.slot);
    }
}
