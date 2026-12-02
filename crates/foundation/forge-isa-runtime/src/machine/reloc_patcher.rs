//! RelocPatcher — ISA 侧的重定位编码入口。
//!
//! 重定位框架只处理通用概念（[`RelocKind::absolute`] / [`RelocKind::relative`]）；
//! "重定位值怎么进机器码字节"是 **ISA 的事**。v21 W8 起，定宽 ISA 的补丁器
//! **由谱面生成**（`[asm.reloc.<名>]` 的 `operand`/`via`/`addend` ＋ 该指令 `Label` 槽
//! 的字段散布位段），生成物在 `impl TargetMachine` 里覆写
//! [`TargetMachine::reloc_patcher`](crate::machine::target::TargetMachine)，
//! 因此**不再有宿主按 ISA 名的分发，也没有手写补丁器**。
//!
//! 变长（`prefix_scan`）ISA 不生成补丁器：那边 label 槽是尾部连续 imm，
//! [`CodeSink::finish`](crate::emit::CodeSink::finish) 的通用路径本就正确
//! （x86 因此也删掉了自己那个与通用路径逐字节等价的 patcher）。
//!
//! 局部标签、JIT 和模拟执行器共用 [`apply_relocation`] 计算直接／槽地址及页差。
//! 后端只消费数学值和语义名，不读取宿主地址，也不再叠加 addend或重新对齐PC。

pub use crate::relocation::apply as apply_relocation;
use crate::{IrError, RelocKind};

/// 编码已计算的数学值。field 恰好是该记录声明的字节范围，semantic 为谱面名字。
/// 具体位段必须检查范围、缩放和对齐；不能把字段宽度误当作指针宽度。
/// 框架提供私有字段副本，后端报错时原始代码保持不变。
/// endian 是该字段的编码端序；单端序后端须验证，多端序实现按记录选择，不能用数据布局替代。
pub trait RelocPatcher: Send + Sync {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        semantic: &str,
        value: i128,
        endian: forge_ir::Endianness,
    ) -> Result<(), IrError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::CodeSink;
    use crate::ir::Block;

    /// x86 语义（v21 W8 起由**通用路径**承担，patcher 已删）：rel32 = target − site + adj。
    /// 这里直接钉住 `CodeSink::finish` 的通用写入，防止将来"修"成别的语义。
    #[test]
    fn generic_path_patches_rel32_like_x86() {
        let mut s = CodeSink::new(forge_ir::Endianness::Little); // 无 patcher ⇒ 通用路径
        s.put1(0xE8);
        s.put4(0);
        s.put_bytes(&[0, 0, 0, 0]);
        s.bind_label(Block::new(1)); // label 落在 offset 9
        s.use_label_at(1, Block::new(1), RelocKind::REL4);
        let (code, relocs) = s.finish().unwrap();
        assert!(relocs.is_empty());
        // target(9) − site(1) + adj(−4) = 4
        assert_eq!(&code[1..5], &4i32.to_le_bytes());
    }

    /// 绝对地址只有布局后才能求值；同一产物放在不同基址必须得到不同地址。
    #[test]
    fn generic_path_patches_abs8_like_x86() {
        let mut s = CodeSink::new(forge_ir::Endianness::Little);
        s.put_bytes(&[0u8; 8]);
        s.bind_label(Block::new(2)); // label 落在 offset 8
        s.use_label_at(0, Block::new(2), RelocKind::ABS8);
        let (code, relocs) = s.finish().unwrap();
        assert_eq!(relocs.len(), 1);
        assert_eq!(relocs[0].symbol, crate::SymbolRef::CodeOffset(8));
        for base in [0x1000, 0xfedc_0000_0000_0000] {
            let mut linked = code.clone();
            let target = relocs[0]
                .symbol
                .code_address(base, code.len())
                .unwrap()
                .unwrap();
            apply_relocation(&mut linked, &relocs[0], target, base, None).unwrap();
            assert_eq!(&linked, &(base + 8).to_le_bytes());
        }
    }
}
