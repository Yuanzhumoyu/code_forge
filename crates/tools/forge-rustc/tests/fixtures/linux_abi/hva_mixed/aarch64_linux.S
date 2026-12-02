/* 此启动器只用于明确选定的 AArch64 LP64 Linux UAPI；不参与 HVA 调用或返回。 */
.text
.global _start
_start:
    ldr x0,[sp]
    add x1,sp,#8
    bl hva_linux_entry
    mov x8,#93
    svc #0
    brk #0
.global hva_write
hva_write:
    mov x8,#64
    svc #0
    ret
.section .note.GNU-stack,"",@progbits
