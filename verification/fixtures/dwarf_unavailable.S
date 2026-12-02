/* 独立消费夹具：真实内存提供布局，运行时开关决定源码位置是否可用。 */
#if __SIZEOF_POINTER__ == 4
# define ADDRESS .long
#elif __SIZEOF_POINTER__ == 8
# define ADDRESS .quad
#else
# error 调试地址载体需要工具链显式支持
#endif

.section .data
.globl probe_values
probe_values:
.long 11, 29
probe_size:
.long 8
probe_offset:
.long 4
.globl probe_valid
probe_valid:
.long 1

#ifdef _WIN32
.section .debug_abbrev,"dr"
#else
.section .debug_abbrev
#endif
.Labbrev:
/* 编译单元、动态结构、静态成员、动态成员、标量、变量。 */
.uleb128 1, 0x11
.byte 1
.uleb128 0x03, 0x08, 0x13, 0x05
.byte 0, 0
.uleb128 2, 0x13
.byte 1
.uleb128 0x03, 0x08, 0x0b, 0x18
.byte 0, 0
.uleb128 3, 0x0d
.byte 0
.uleb128 0x03, 0x08, 0x49, 0x13, 0x38, 0x0f
.byte 0, 0
.uleb128 4, 0x0d
.byte 0
.uleb128 0x03, 0x08, 0x49, 0x13, 0x38, 0x18
.byte 0, 0
.uleb128 5, 0x24
.byte 0
.uleb128 0x03, 0x08, 0x0b, 0x0f, 0x3e, 0x0f
.byte 0, 0
.uleb128 6, 0x34
.byte 0
.uleb128 0x03, 0x08, 0x49, 0x13, 0x02, 0x18, 0x3f, 0x19
.byte 0, 0, 0

#ifdef _WIN32
.section .debug_info,"dr"
#else
.section .debug_info
#endif
.Lcu:
.long .Lend - .Lheader
.Lheader:
.short 5
.byte 1, __SIZEOF_POINTER__
#ifdef _WIN32
.secrel32 .Labbrev
#else
.long .Labbrev
#endif
.uleb128 1
.asciz "runtime-unavailable-consumer"
.short 2
.Lstructure:
.uleb128 2
.asciz "DynamicPair"
.uleb128 .Lsize_end - .Lsize
.Lsize:
.byte 0x03
ADDRESS probe_size
.byte 0x94, 4
.Lsize_end:
.uleb128 3
.asciz "prefix"
.long .Lscalar - .Lcu
.uleb128 0
.uleb128 4
.asciz "tail"
.long .Lscalar - .Lcu
.uleb128 .Loffset_end - .Loffset
.Loffset:
.byte 0x03
ADDRESS probe_offset
.byte 0x94, 4, 0x22
.Loffset_end:
.byte 0
.Lscalar:
.uleb128 5
.asciz "u32"
.uleb128 4, 7
.uleb128 6
.asciz "probe_valid"
.long .Lscalar - .Lcu
.uleb128 1 + __SIZEOF_POINTER__
.byte 0x03
ADDRESS probe_valid

/* 三个变量都先交付真实地址，再由同一个运行时条件撤销位置。 */
.macro VARIABLE name, piece
.uleb128 6
.asciz "\name"
.long .Lstructure - .Lcu
.uleb128 .Lexpr_end\@ - .Lexpr\@
.Lexpr\@:
.byte 0x03
ADDRESS probe_valid
.byte 0x94, 4, 0x28
.short .Llive\@ - .Lbranch\@
.Lbranch\@:
.if \piece >= 0
.byte 0x93
.uleb128 \piece
.endif
.byte 0x2f
.short .Lexpr_end\@ - .Lskip\@
.Lskip\@:
.Llive\@:
.byte 0x03
ADDRESS probe_values
.Lexpr_end\@:
.endm
VARIABLE conditional_empty, -1
VARIABLE conditional_piece0, 0
VARIABLE conditional_piece8, 8
.byte 0
.Lend:
