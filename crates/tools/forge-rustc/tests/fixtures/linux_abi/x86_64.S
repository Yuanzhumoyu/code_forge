.text
.globl _start
_start:
    andq $-16, %rsp
    call linux_main
    ud2
.globl linux_write
linux_write:
    movl $1, %eax
    syscall
    ret
.globl linux_uname
linux_uname:
    movl $63, %eax
    syscall
    ret
.globl linux_poweroff
linux_poweroff:
    movl $169, %eax
    movl $0xfee1dead, %edi
    movl $672274793, %esi
    movl $0x4321fedc, %edx
    xorl %r10d, %r10d
    syscall
    ud2
.section .note.GNU-stack,"",@progbits
