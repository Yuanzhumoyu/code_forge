"""产物静态质量指标解析器的固定文本测试（不调用外部工具）。"""

import unittest

import artifact_metrics


READOBJ_COFF = """Sections [
  Section {
    Name: .text
    VirtualSize: 0x10
    Size: 0x2A
  }
  Section {
    Name: .data
    Size: 0x4
  }
]
"""

READOBJ_ELF = """Sections [
  Section {
    Index: 1
    Name: .text
    Type: SHT_PROGBITS (0x1)
    Size: 123
  }
]
"""

OBJDUMP = """Sections:
Idx Name          Size      VMA               LMA               File off  Algn
  0 .text         0000002a  0000000000000000  0000000000000000  00000040  2**4
  1 .data         00000004  0000000000000030  0000000000000030  00000070  2**2
"""

X86_DISASM = """0000000000000000 <f>:
       0: 55                            pushq %rbp
       1: 48 89 e5                      movq %rsp, %rbp
       4: 74 02                         je 0x8
       6: c3                            retq
       7: e8 00 00 00 00                callq 0xc
"""

ARM64_DISASM = """0000000000000000 <f>:
       0: fd 7b bf a9  str x29, [sp, #-16]!
       4: fd 03 00 91  mov x29, sp
       8: 40 00 00 54  b.eq 0x10
       c: c0 03 5f d6  ret
"""

RISCV_DISASM = """0000000000000000 <f>:
       0: 13 01 01 00  addi sp, sp, 0
       4: 63 04 05 00  beq a0, zero, 0x8
       8: 67 80 00 00  ret
"""


class SectionParsingTests(unittest.TestCase):
    def test_readobj_coff_and_elf(self):
        self.assertEqual(artifact_metrics.parse_readobj_sections(READOBJ_COFF),
                         {'.text': 0x2A, '.data': 4})
        self.assertEqual(artifact_metrics.parse_readobj_sections(READOBJ_ELF), {'.text': 123})
        # LLVM 20 的 ELF 输出在名字后带字符串表索引 `Name: .text (1)`。
        indexed = 'Sections [\n  Section {\n    Name: .text (1)\n    Size: 42\n  }\n]\n'
        self.assertEqual(artifact_metrics.parse_readobj_sections(indexed), {'.text': 42})

    def test_objdump_fallback(self):
        self.assertEqual(artifact_metrics.parse_objdump_sections(OBJDUMP),
                         {'.text': 0x2A, '.data': 4})


class DisassemblyTests(unittest.TestCase):
    def test_x86_instruction_and_branch_counts(self):
        self.assertEqual(artifact_metrics.parse_disassembly(X86_DISASM),
                         {'instructions': 5, 'branches': 3})

    def test_arm64_and_riscv_branch_names(self):
        self.assertEqual(artifact_metrics.parse_disassembly(ARM64_DISASM),
                         {'instructions': 4, 'branches': 2})
        self.assertEqual(artifact_metrics.parse_disassembly(RISCV_DISASM),
                         {'instructions': 3, 'branches': 2})

    def test_labels_and_empty_lines_are_not_instructions(self):
        text = "0000000000000000 <f>:\n\n0000000000000004 <g>:\n"
        self.assertEqual(artifact_metrics.parse_disassembly(text),
                         {'instructions': 0, 'branches': 0})


if __name__ == '__main__':
    unittest.main()
