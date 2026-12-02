//! 二进制格式的**唯一事实源**：魔数、版本、段 id 与段名。
//!
//! 字节级规范见 `docs/archive/forge-ir-binary-serialization-plan.md` §2（参考文档
//! `docs/reference/binary-format.md` 在 B5 落地）。本文件只放**常量与枚举**，
//! 读写实现分别在 [`super::writer`] / [`super::reader`]。

/// 文件魔数（8 字节，含 NUL 终止）。
pub const MAGIC: [u8; 8] = *b"FORGEIR\0";

/// 当前格式版本。
///
/// 写侧写入、读侧比对；不相等即 `IrError::BinaryDecode`——**不做兼容层**
/// （仓库既有决策"无需兼容旧版本结构"）。段结构或指令契约变化必须升级版本，
/// 同一版本内不得修改字段顺序或解释。
///
/// 版本史：
/// - **1**（2026-09-19）：容器 + STRINGS/TYPES/CONSTS/METADATA/FUNCS/GLOBALS/MODULE，
///   段表条目 `{ id, offset, len }`；
/// - **2**（2026-09-19）：段表条目增 `raw_len`（`0` = 段体未压缩，`>0` = 该段体经
///   [`crate::binary::pack`] 压缩、解压后为该字节数）。压缩**只在真的更小时启用**，
///   因此不作开关、无旋钮，也不影响段的解码顺序与语义。
/// - **3**（2026-09-24，v20 A2）：调用约定从 16 变体的 `CallConv` 换成
///   `CallConvId::{Builtin(ConvName), Named(ImmStr), Index(u32)}`——`TYPES` 段签名体里
///   那 1 字节判别值改成 `tag`（0 内置 / 1 命名 / 2 数值）+ 载荷（内置 = 稳定小整数、
///   命名 = 字符串表下标、数值 = varint）。破坏性更新：旧流在头部就报版本不符。
/// - **4**（2026-10-11，v26 M2）：删 `Instruction::isel_strategy`（IR 字段 + 三个访问器 +
///   `ir/isel_strategy.rs` 类型本体）。它只有存取与二进制往返、**后端零读点**（`forge-opt`
///   那几处是克隆时顺手保留的透传），属"无消费者面"。`FUNCS` 段的指令记录少一个
///   `Option<str>`。破坏性更新：旧流在头部就报版本不符。
/// - **6**（2026-10-18，v28 新常量池）：`CONSTS` 改为带 tag 单流（bits / big / vector /
///   aggregate），int/float 合并为 `bits`、聚合并入 `ConstId`（删 `AggId`）、`Immediate`
///   去 `Agg`（聚合操作数走 `Const` 的 tag）、池无预置槽。破坏性更新：无兼容读取。
/// - **7**（2026-11-06）：独立 AtomicLoad/AtomicStore，所有原子指令带同步范围和
///   精确对齐；删除 MemFlags 的 acquire/release 提示。拒绝旧语义，防止缓存静默丢序。
/// - **8**（2026-11-06）：增加 OutgoingArgAddr，传出区地址与私有帧槽分开建模。
/// - **9**（2026-11-06）：Alloca 统一元素、数量、对齐、地址空间四字段；旧缺字段形态拒绝。
/// - **10**（2026-11-07）：整数除法统一除零与 MIN/-1 定值语义，拒绝旧缓存解释。
/// - **11**（2026-11-07）：AsmBr 显式 CFG 出口与边参数；删除 InlineAsm 的隐式整数标签。
/// - **12**（2026-11-07）：AsmResult 在每条专用出口定义汇编输出，拒绝旧输出契约。
/// - **13**（2026-11-07）：布局删除最大对齐上限和推测的向量能力；统一聚合最小
///   对齐及对象步长语义，旧布局缓存直接拒绝。
/// - **14**（2026-11-07）：全局初值表达式显式区分已求值与链接期状态；
///   嵌套符号初值保留完整表达式，旧占位字节缓存直接拒绝。
/// - **15**（2026-11-07）：调用约定、显式固定前缀、返回属性和变参转发采用
///   CallSite 字段；删除调用立即数标记，拒绝丢失调用接口事实的旧缓存。
/// - **16**（2026-11-07）：链接期全局初值携带结构表达式和目标字段偏移，
///   旧版仅含打印文本的初值直接拒绝。
/// - **17**（2026-11-08）：增加显式饱和浮点转整数指令，AddrSpaceCast 采用指针转换
///   类型契约，拒绝旧指令契约缓存。
/// - **18**（2026-11-13）：参数／返回属性保留整组载体的 consecutive 分配约束。
/// - **19**（2026-11-14）：源码位置保留函数内作用域身份，旧缓存不能丢失词法与内联所有权。
/// - **20**（2026-11-15）：独立 TlsAddr 指令保留访问模型，旧指令编号缓存直接拒绝。
pub const IR_FORMAT_VERSION: u16 = 20;

/// producer 串（写入头部，**仅用于诊断**；跨版本不保证字节流逐字节相同）。
///
/// 头部自包含（varint 长度 + UTF-8），不引用字符串表：头部诊断不依赖任何段。
pub const PRODUCER: &str = concat!("forge-ir ", env!("CARGO_PKG_VERSION"));

/// 段 id。
///
/// **顺序即写入顺序**（依赖：前者是后者的输入），也是段表与段体的排序键。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum SectionId {
    /// 兼容位标记（`flags` varint，当前恒为 0）。
    Compat = 0x00,
    /// 字符串表（索引 0 恒为空串）。
    Strings = 0x01,
    /// 类型存储：内建类型表 + 命名类型 + `DataLayout` + 签名表。
    Types = 0x02,
    /// 常量池 6 通道。
    Consts = 0x03,
    /// 元数据节点表。
    Metadata = 0x04,
    /// 函数表（签名 + `dfg` + `layout` + 属性）。
    Funcs = 0x05,
    /// 全局变量、别名、comdat、符号信息。
    Globals = 0x06,
    /// 模块级事实：目标三元组、`source_filename`、模块 asm、函数名表。
    Module = 0x07,
}

impl SectionId {
    /// 全部段（按写入顺序）。
    pub const ALL: [SectionId; 8] = [
        SectionId::Compat,
        SectionId::Strings,
        SectionId::Types,
        SectionId::Consts,
        SectionId::Metadata,
        SectionId::Funcs,
        SectionId::Globals,
        SectionId::Module,
    ];

    /// 由字节还原段 id；未知取值返回 `None`（读侧据此 fail-closed，**不跳过**）。
    pub const fn from_u8(byte: u8) -> Option<Self> {
        Some(match byte {
            0x00 => SectionId::Compat,
            0x01 => SectionId::Strings,
            0x02 => SectionId::Types,
            0x03 => SectionId::Consts,
            0x04 => SectionId::Metadata,
            0x05 => SectionId::Funcs,
            0x06 => SectionId::Globals,
            0x07 => SectionId::Module,
            _ => return None,
        })
    }

    /// 段 id 的字节值。
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// 段名（错误消息与 `BinaryCompat` 展示用）。
    pub const fn name(self) -> &'static str {
        match self {
            SectionId::Compat => "COMPAT",
            SectionId::Strings => "STRINGS",
            SectionId::Types => "TYPES",
            SectionId::Consts => "CONSTS",
            SectionId::Metadata => "METADATA",
            SectionId::Funcs => "FUNCS",
            SectionId::Globals => "GLOBALS",
            SectionId::Module => "MODULE",
        }
    }
}
