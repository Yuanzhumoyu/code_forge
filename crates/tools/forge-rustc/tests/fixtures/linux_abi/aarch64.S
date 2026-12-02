.text
.globl _start
_start:
    bl linux_main
    brk #0
.globl linux_write
linux_write:
    mov x8, #64
    svc #0
    ret
.globl linux_uname
linux_uname:
    mov x8, #160
    svc #0
    ret
.globl linux_poweroff
linux_poweroff:
    mov x8, #142
    movz x0, #0xdead
    movk x0, #0xfee1, lsl #16
    movz x1, #0x5169
    movk x1, #0x2812, lsl #16
    movz x2, #0xfedc
    movk x2, #0x4321, lsl #16
    mov x3, #0
    svc #0
    brk #0
.section .note.GNU-stack,"",@progbits
