set pagination off
set confirm off
set charset UTF-8
break observe_case
break observe_runtime_layout
run
set $data = data
set $other = other
set $size = size
set $other_size = expected_other_size
set $offset = tail_offset
if which != 1
  quit 31
end
up
set language c
if (void *)&left != $data || (void *)&right != $other || sizeof(left) != $size || sizeof(right) != $other_size
  quit 32
end
if left.tag != 17 || right.tag != 43 || (char *)&left.tail - (char *)&left != $offset
  quit 33
end
if sizeof(left.tail) != 12 || sizeof(right.tail) != 20
  quit 34
end
if left.tail[0] != 7 || left.tail[1] != 11 || left.tail[2] != 19
  quit 35
end
if right.tail[0] != 23 || right.tail[1] != 29 || right.tail[2] != 31 || right.tail[3] != 37 || right.tail[4] != 41
  quit 36
end
printf "FRESH_GDB_CASE_OK|1\n"
continue
set $data = data
set $size = size
set $offset = tail_offset
if which != 2
  quit 41
end
up
set language c
if (void *)&value != $data || sizeof(value) != $size || sizeof(value.tail) != 0
  quit 42
end
if (char *)&value.tail - (char *)&value != $offset
  quit 43
end
printf "DYNAMIC_ARRAY_TYPES_BEGIN\n"
ptype value.tail
printf "FRESH_GDB_CASE_OK|2\n"
continue
set $data = data
set $size = size
set $offset = tail_offset
if which != 3
  quit 51
end
up
set language c
if (void *)&value != $data || sizeof(value) != $size || sizeof(value.tail) != 0
  quit 52
end
if (char *)&value.tail - (char *)&value != $offset
  quit 53
end
ptype value.tail
printf "DYNAMIC_ARRAY_TYPES_END\n"
printf "FRESH_GDB_CASE_OK|3\n"
continue
set $data = data
set $size = size
set $offset = tail_offset
if which != 4
  quit 61
end
up
set language c
if (void *)&value != $data || sizeof(value) != $size || sizeof(value.tail) != 32
  quit 62
end
if (char *)&value.tail - (char *)&value != $offset
  quit 63
end
printf "FRESH_GDB_CASE_OK|4\n"
continue
set $runtime_table = (unsigned long long *)metadata
set $saved_alignment = $runtime_table[2]
up
set language c
if $saved_alignment != 32 || sizeof(value) != 64 || sizeof(value.tail) != 32
  quit 64
end
# 非法对齐另由 unavailable.gdb 严格探测，消费端缺口保持开放。
if sizeof(value) != 64 || sizeof(value.tail) != 32
  quit 65
end
continue
set $data = data
set $size = size
set $offset = tail_offset
if which != 5
  quit 71
end
up
set language c
if (void *)&value != $data || sizeof(value) != $size || sizeof(value.tail) != 0
  quit 72
end
if (char *)&value.tail - (char *)&value != $offset
  quit 73
end
printf "FRESH_GDB_CASE_OK|5\n"
continue
set $data = data
set $size = size
if which != 6
  quit 81
end
up
set language c
if (void *)value != $data || sizeof(*value) != $size || value->tag != 47
  quit 82
end
set language rust
if value.first[0] != 7 || value.first[1] != 11 || value.first[2] != 19
  quit 83
end
if value.second[0] != 23 || value.second[1] != 29 || value.second[2] != 31 || value.second[3] != 37 || value.second[4] != 41
  quit 84
end
printf "FRESH_GDB_CASE_OK|6\n"
continue
set $data = data
set $size = size
if which != 7
  quit 91
end
up
set language c
if (void *)value != $data || sizeof(*value) != $size || sizeof(value->pointers) != 32
  quit 92
end
set language rust
if value.pointers[0][0] != 7 || value.pointers[0][1] != 11 || value.pointers[0][2] != 19
  quit 93
end
if value.pointers[1][0] != 23 || value.pointers[1][1] != 29 || value.pointers[1][2] != 31 || value.pointers[1][3] != 37 || value.pointers[1][4] != 41
  quit 94
end
printf "FRESH_GDB_CASE_OK|7\n"
continue
printf "FRESH_GDB_ALL_OK|7\n"
