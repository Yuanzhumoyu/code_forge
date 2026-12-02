// 改变 SP 后读回并恢复；只写回原值无法识别被错误编码成写 XZR 的空操作。
mov x9, sp
sub x10, x9, #16
mov sp, x10
mov x11, sp
mov sp, x9
sub x0, x11, x10
add x0, x0, #42
ret
