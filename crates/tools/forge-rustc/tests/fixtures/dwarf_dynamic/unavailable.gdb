# 非法运行时布局的严格探针；当前 GDB 未通过，此脚本不计入合法七类验收。
set pagination off
set confirm off
set print frame-arguments none
set language c
break observe_runtime_layout
run
set $runtime_table = (unsigned long long *)metadata
set $saved_alignment = $runtime_table[2]
up
set language c
if $saved_alignment != 32 || sizeof(value) != 64 || sizeof(value.tail) != 32
  quit 64
end
printf "RUNTIME_FAILURE_BEGIN\n"
set $runtime_table[2] = 3
print value.tail
set $runtime_table[2] = $saved_alignment
if sizeof(value) != 64 || sizeof(value.tail) != 32
  quit 65
end
printf "RUNTIME_FAILURE_END\n"
continue
