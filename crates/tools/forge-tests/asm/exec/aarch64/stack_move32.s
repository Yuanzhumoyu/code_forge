// WSP 搬移只保留低 32 位；保存完整 SP，并在返回前恢复，避免依赖入口地址宽度。
mov x9, sp
mov w10, wsp
// 写入不同但仍对齐的值，避免无效写入也能通过；恢复前不访问栈内存。
sub w10, w10, #16
mov wsp, w10
mov w11, wsp
mov sp, x9
sub w0, w11, w10
add w0, w0, #42
ret
