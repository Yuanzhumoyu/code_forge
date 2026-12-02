# RV32IMAFD 裸机验证壳，设备地址来自 QEMU virt 平台；不是通用后端的机器事实。
# 真实指令由 Clang MC 编码；不借用 RV64 的 li64、fmv.x.d 或 ELF64 壳。
.option norvc
.section .text.boot,"ax"
.globl _start
_start:
    la sp, stack_top
    # 开启浮点寄存器文件，允许 ILP32D 的保存与参数搬运。
    li t0, 0x6000
    csrs mstatus, t0
    call guest_entry
    la t0, record
    # ILP32D 的 uint64_t 返回使用 a0:a1；必须采集两个真实 32 位寄存器。
    sw a0, 8(t0)
    sw a1, 12(t0)
    li t1, 0x10000000
    li t2, 16
1:
    lbu t3, 0(t0)
    sb t3, 0(t1)
    addi t0, t0, 1
    addi t2, t2, -1
    bnez t2, 1b
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
2:
    j 2b
.balign 16
guest_entry:
    .incbin "image.bin"
.section .data
.balign 4
record:
    .byte 0x46,0x47,0x52,0x53,1,8,0,0
    .zero 8
.section .bss
.balign 16
    .space 65536
stack_top:
