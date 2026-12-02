//! 每个汇编样本显式声明平台和段，非零地址与逆序合成共同覆盖重基址。
pub const X64: &str = ".build_version macos,11,0
.subsections_via_symbols
.section __TEXT,__text,regular,pure_instructions
Lanchor:
.space 48
.globl _caller
_caller:
callq _callee
leaq Lpayload(%rip), %rax
movl $9, Lpayload(%rip)
retq
.section __DATA,__data
Lpayload:
.space 5
.globl _payload
_payload:
.quad Lanchor+3
.globl _external
_external:
.quad _callee+5
.globl _difference
_difference:
.quad _payload-_caller+7
.comm _shared,4,3
";
pub const X64_CALLEE: &str = ".build_version macos,11,0
.subsections_via_symbols
.text
.p2align 6
.space 64
.globl _callee
_callee:
retq
.data
.space 21
.comm _shared,32,5
.zerofill __DATA,__bss,_zero,8192,12
";
pub const ARM64: &str = ".build_version macos,11,0
.subsections_via_symbols
.text
.globl _caller
_caller:
bl _callee+4
adrp x0, _payload+8@PAGE
add x0, x0, _payload+8@PAGEOFF
ret
.data
.globl _payload
_payload:
.quad _callee+5
.space 16
.globl _difference
_difference:
.quad _payload-_caller+7
";
pub const ARM64_CALLEE: &str = ".build_version macos,11,0
.subsections_via_symbols
.text
.p2align 6
.space 64
.globl _callee
_callee:
nop
ret
.data
.space 8192
";
pub const I386: &str = ".build_version macos,11,0
.text
Lanchor:
.space 16
.globl _caller
_caller:
retl
.data
.globl _payload
_payload:
.long Lanchor+3
.long _payload-Lanchor+7
";
pub const I386_CALLEE: &str = ".build_version macos,11,0
.text
.space 64
.globl _callee
_callee:
retl
.data
.space 24
";
