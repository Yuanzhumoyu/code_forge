/* Linux generic syscall ABI 不随 RISC-V 指针宽度改变；汇编器决定 li 与地址载体宽度。 */
.text
.globl _start
_start:
    call linux_main
    ebreak
.globl linux_write
linux_write:
    li a7, 64
    ecall
    ret
.globl linux_uname
linux_uname:
    li a7, 160
    ecall
    ret
.globl linux_poweroff
linux_poweroff:
    li a7, 142
    li a0, 0xfee1dead
    li a1, 0x28121969
    li a2, 0x4321fedc
    li a3, 0
    ecall
    ebreak
.section .note.GNU-stack,"",@progbits
